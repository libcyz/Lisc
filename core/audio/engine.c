/*
 * Native C audio engine backed by single-header miniaudio.
 * One calloc per instance; zero heap churn across track switches.
 */
#define MA_NO_ENCODING
#define MA_NO_GENERATION
#define MA_NO_NODE_GRAPH
#define MA_NO_ENGINE
#define MA_NO_RESOURCE_MANAGER

#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio.h"
#include "engine.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#define AUDIO_CH        2u
#define AUDIO_RATE      44100u
#define DECODE_CHUNK    2048u
#define MONO_CHUNK      512u

/* Ownership bits (protected by ctrl_lock). */
#define OWN_DEV         (1u << 0)
#define OWN_RB          (1u << 1)
#define OWN_DEC         (1u << 2)
#define OWN_IO          (1u << 3)
#define OWN_THREAD      (1u << 4)
#define OWN_NULL_DEV    (1u << 5)
#define OWN_SHUTDOWN    (1u << 6)

/* Playback bits (protected by audio_lock); low 3 bits match LISC_F_*. */
#define ST_LOADED       LISC_F_LOADED
#define ST_PAUSED       LISC_F_PAUSED
#define ST_ENDED        LISC_F_ENDED
#define ST_DECODE_EOF   (1u << 3)
#define ST_ABORT        (1u << 4)
#define ST_SEEK_PENDING (1u << 5)

struct lisc_audio {
	ma_mutex ctrl_lock;
	ma_spinlock audio_lock;
	ma_event wake;

	ma_device dev;
	ma_pcm_rb rb;
	ma_decoder dec;
	ma_thread thread;
	struct lisc_io io;
	float decode_buf[DECODE_CHUNK * AUDIO_CH];
	uint32_t owned;

	/* Protected by audio_lock. */
	uint64_t gen;
	uint64_t frames_played;
	uint64_t seek_frame;
	uint64_t seek_serial;
	double dur_secs;
	uint32_t rate;
	uint32_t state;
	float gain;

	lisc_pcm_fn pcm_cb;
	void *pcm_user;
};

static ma_encoding_format map_fmt(int fmt)
{
	switch (fmt) {
	case LISC_FMT_MP3:  return ma_encoding_format_mp3;
	case LISC_FMT_FLAC: return ma_encoding_format_flac;
	case LISC_FMT_WAV:  return ma_encoding_format_wav;
	default:            return ma_encoding_format_unknown;
	}
}

static ma_result io_read(ma_decoder *dec, void *buf, size_t bytes,
			 size_t *read_out)
{
	const struct lisc_io *io = dec->pUserData;
	size_t n = (io && io->read) ? io->read(io->user, buf, bytes) : 0;

	if (read_out)
		*read_out = n;
	return (io && io->read) ? MA_SUCCESS : MA_ERROR;
}

static ma_result io_seek(ma_decoder *dec, ma_int64 off, ma_seek_origin orig)
{
	const struct lisc_io *io = dec->pUserData;
	int whence = (orig == ma_seek_origin_start) ? 0 :
		     (orig == ma_seek_origin_current) ? 1 :
		     (orig == ma_seek_origin_end) ? 2 : -1;

	if (!io || !io->seek)
		return MA_NOT_IMPLEMENTED;
	if (whence < 0)
		return MA_INVALID_ARGS;
	return io->seek(io->user, (int64_t)off, whence) == 0
		? MA_SUCCESS : MA_ERROR;
}

static void close_io(struct lisc_audio *a)
{
	void (*fn)(void *);
	void *user;

	if (!(a->owned & OWN_IO))
		return;
	fn = a->io.close;
	user = a->io.user;
	memset(&a->io, 0, sizeof(a->io));
	a->owned &= ~OWN_IO;
	if (fn)
		fn(user);
}

static void tap_mono_pcm(struct lisc_audio *a, const float *stereo,
			 uint32_t frames, uint32_t rate)
{
	float mono[MONO_CHUNK];
	uint32_t off = 0, i;

	while (off < frames) {
		uint32_t n = frames - off;
		if (n > MONO_CHUNK)
			n = MONO_CHUNK;
		for (i = 0; i < n; i++) {
			size_t k = (size_t)(off + i) * AUDIO_CH;
			mono[i] = 0.5f * (stereo[k] + stereo[k + 1]);
		}
		a->pcm_cb(a->pcm_user, mono, n, rate);
		off += n;
	}
}

/* Realtime audio callback: brief spinlock copy, pre-volume mono PCM tap. */
static void on_audio_data(ma_device *dev, void *out_raw, const void *in,
			  ma_uint32 frames)
{
	struct lisc_audio *a = dev->pUserData;
	float *out = out_raw;
	uint32_t copied = 0, rate, i;
	float gain;
	int tap = 0;

	(void)in;
	if (!a || !out || frames == 0)
		return;

	ma_spinlock_lock(&a->audio_lock);
	gain = a->gain;
	rate = a->rate ? a->rate : AUDIO_RATE;
	if ((a->state & (ST_LOADED | ST_PAUSED | ST_ENDED)) == ST_LOADED &&
	    (a->owned & OWN_RB)) {
		while (copied < frames) {
			ma_uint32 n = frames - copied;
			void *src = NULL;

			if (ma_pcm_rb_acquire_read(&a->rb, &n, &src) != MA_SUCCESS || !n)
				break;
			memcpy(out + (size_t)copied * AUDIO_CH, src,
			       (size_t)n * AUDIO_CH * sizeof(float));
			ma_pcm_rb_commit_read(&a->rb, n);
			copied += n;
		}
		a->frames_played += copied;
		if (copied < frames && (a->state & ST_DECODE_EOF) &&
		    ma_pcm_rb_available_read(&a->rb) == 0)
			a->state |= ST_ENDED;
		tap = (copied > 0 && a->pcm_cb != NULL);
	}
	ma_spinlock_unlock(&a->audio_lock);

	if (copied < frames)
		memset(out + (size_t)copied * AUDIO_CH, 0,
		       (size_t)(frames - copied) * AUDIO_CH * sizeof(float));
	if (tap)
		tap_mono_pcm(a, out, copied, rate);
	if (copied > 0 && fabsf(gain - 1.0f) > 1e-5f) {
		uint32_t samples = copied * AUDIO_CH;
		for (i = 0; i < samples; i++) {
			float v = out[i] * gain;
			if (gain > 1.0f)
				v = v > 1.0f ? 1.0f : (v < -1.0f ? -1.0f : v);
			out[i] = v;
		}
	}
}

static void rb_commit_decoded(struct lisc_audio *a, uint32_t total,
			      uint64_t serial)
{
	uint32_t off = 0;

	ma_spinlock_lock(&a->audio_lock);
	if (!(a->state & (ST_ABORT | ST_SEEK_PENDING)) &&
	    a->seek_serial == serial) {
		while (off < total) {
			ma_uint32 n = total - off;
			void *dst = NULL;

			if (ma_pcm_rb_acquire_write(&a->rb, &n, &dst) != MA_SUCCESS || !n)
				break;
			memcpy(dst, a->decode_buf + (size_t)off * AUDIO_CH,
			       (size_t)n * AUDIO_CH * sizeof(float));
			ma_pcm_rb_commit_write(&a->rb, n);
			off += n;
		}
	}
	ma_spinlock_unlock(&a->audio_lock);
}

static ma_thread_result MA_THREADCALL decode_loop(void *arg)
{
	struct lisc_audio *a = arg;

	for (;;) {
		uint64_t seek_frame = 0, serial = 0;
		ma_uint64 got = 0;
		ma_uint32 avail;
		uint32_t st;

		ma_spinlock_lock(&a->audio_lock);
		st = a->state;
		serial = a->seek_serial;
		if (st & ST_SEEK_PENDING) {
			seek_frame = a->seek_frame;
			a->state &= ~ST_SEEK_PENDING;
		}
		avail = ma_pcm_rb_available_write(&a->rb);
		ma_spinlock_unlock(&a->audio_lock);

		if (st & ST_ABORT)
			break;
		if (st & ST_SEEK_PENDING) {
			ma_result res = ma_decoder_seek_to_pcm_frame(&a->dec, seek_frame);
			ma_spinlock_lock(&a->audio_lock);
			if (!(a->state & ST_ABORT) && a->seek_serial == serial) {
				ma_pcm_rb_reset(&a->rb);
				if (res == MA_SUCCESS) {
					a->frames_played = seek_frame;
					a->state &= ~(ST_DECODE_EOF | ST_ENDED);
				} else {
					a->state |= ST_DECODE_EOF;
				}
			}
			ma_spinlock_unlock(&a->audio_lock);
			continue;
		}
		if (st & ST_DECODE_EOF) {
			ma_event_wait(&a->wake);
			continue;
		}
		if (avail < DECODE_CHUNK) {
			ma_sleep(5);
			continue;
		}

		ma_decoder_read_pcm_frames(&a->dec, a->decode_buf, DECODE_CHUNK, &got);
		if (got == 0) {
			ma_spinlock_lock(&a->audio_lock);
			if (!(a->state & (ST_ABORT | ST_SEEK_PENDING)) &&
			    a->seek_serial == serial)
				a->state |= ST_DECODE_EOF;
			ma_spinlock_unlock(&a->audio_lock);
			continue;
		}
		/* Sole producer + avail >= DECODE_CHUNK guarantees immediate fit. */
		rb_commit_decoded(a, (uint32_t)got, serial);
	}
	return (ma_thread_result)0;
}

static void stop_track_locked(struct lisc_audio *a)
{
	ma_spinlock_lock(&a->audio_lock);
	a->state = ST_ABORT;
	a->frames_played = 0;
	a->dur_secs = -1.0;
	ma_spinlock_unlock(&a->audio_lock);

	ma_event_signal(&a->wake);
	if (a->owned & OWN_THREAD) {
		ma_thread_wait(&a->thread);
		a->owned &= ~OWN_THREAD;
	}
	if (a->owned & OWN_RB) {
		ma_spinlock_lock(&a->audio_lock);
		ma_pcm_rb_reset(&a->rb);
		ma_spinlock_unlock(&a->audio_lock);
	}
	if (a->owned & OWN_DEC) {
		ma_decoder_uninit(&a->dec);
		a->owned &= ~OWN_DEC;
	}
	close_io(a);
}

static ma_result ensure_device_locked(struct lisc_audio *a)
{
	ma_device_config cfg;
	ma_result res;

	if (a->owned & OWN_SHUTDOWN)
		return MA_INVALID_OPERATION;
	if (a->owned & OWN_DEV)
		return MA_SUCCESS;

	if (!(a->owned & OWN_RB)) {
		res = ma_pcm_rb_init(ma_format_f32, AUDIO_CH, AUDIO_RATE,
				     NULL, NULL, &a->rb);
		if (res != MA_SUCCESS)
			return res;
		a->owned |= OWN_RB;
	}

	cfg = ma_device_config_init(ma_device_type_playback);
	cfg.playback.format = ma_format_f32;
	cfg.playback.channels = AUDIO_CH;
	cfg.sampleRate = AUDIO_RATE;
	/* 16ms x 2 prevents PipeWire xruns while avoiding 75ms visualizer bursts. */
	cfg.periodSizeInMilliseconds = 16;
	cfg.periods = 2;
	cfg.dataCallback = on_audio_data;
	cfg.pUserData = a;

	if (a->owned & OWN_NULL_DEV) {
		ma_backend null_be[1] = { ma_backend_null };
		res = ma_device_init_ex(null_be, 1, NULL, &cfg, &a->dev);
	} else {
		res = ma_device_init(NULL, &cfg, &a->dev);
	}
	if (res != MA_SUCCESS)
		return res;

	ma_spinlock_lock(&a->audio_lock);
	a->rate = a->dev.sampleRate ? a->dev.sampleRate : AUDIO_RATE;
	ma_spinlock_unlock(&a->audio_lock);

	res = ma_device_start(&a->dev);
	if (res != MA_SUCCESS) {
		ma_device_uninit(&a->dev);
		return res;
	}
	a->owned |= OWN_DEV;
	return MA_SUCCESS;
}

static ma_result open_decoder_locked(struct lisc_audio *a, const char *path,
				     const struct lisc_io *io, uint32_t rate,
				     int fmt)
{
	ma_decoder_config cfg = ma_decoder_config_init(ma_format_f32, AUDIO_CH, rate);
	ma_result res;

	cfg.encodingFormat = map_fmt(fmt);
	if (path) {
		res = ma_decoder_init_file(path, &cfg, &a->dec);
		if (res != MA_SUCCESS && cfg.encodingFormat != ma_encoding_format_unknown) {
			cfg.encodingFormat = ma_encoding_format_unknown;
			res = ma_decoder_init_file(path, &cfg, &a->dec);
		}
		return res;
	}

	a->io = *io;
	a->owned |= OWN_IO;
	res = ma_decoder_init(io_read, io_seek, &a->io, &cfg, &a->dec);
	if (res != MA_SUCCESS && cfg.encodingFormat != ma_encoding_format_unknown) {
		if (a->io.seek)
			a->io.seek(a->io.user, 0, 0);
		cfg.encodingFormat = ma_encoding_format_unknown;
		res = ma_decoder_init(io_read, io_seek, &a->io, &cfg, &a->dec);
	}
	if (res != MA_SUCCESS)
		close_io(a);
	return res;
}

static double query_duration_fast(ma_decoder *dec, uint32_t rate)
{
	ma_uint64 frames = 0;

	/* Skip MP3 full-stream scan; callers supply metadata duration. */
	if (dec->pBackendVTable == &g_ma_decoding_backend_vtable_mp3 || rate == 0)
		return -1.0;
	if (ma_decoder_get_length_in_pcm_frames(dec, &frames) != MA_SUCCESS || !frames)
		return -1.0;
	return (double)frames / (double)rate;
}

struct lisc_audio *lisc_audio_new(lisc_pcm_fn cb, void *user, int null_dev)
{
	struct lisc_audio *a = calloc(1, sizeof(*a));

	if (!a)
		return NULL;
	if (ma_mutex_init(&a->ctrl_lock) != MA_SUCCESS)
		goto err_free;
	if (ma_event_init(&a->wake) != MA_SUCCESS)
		goto err_mutex;

	a->pcm_cb = cb;
	a->pcm_user = user;
	a->dur_secs = -1.0;
	a->gain = 1.0f;
	if (null_dev)
		a->owned |= OWN_NULL_DEV;
	return a;

err_mutex:
	ma_mutex_uninit(&a->ctrl_lock);
err_free:
	free(a);
	return NULL;
}

void lisc_audio_shutdown(struct lisc_audio *a)
{
	if (!a)
		return;
	ma_mutex_lock(&a->ctrl_lock);
	if (!(a->owned & OWN_SHUTDOWN)) {
		a->owned |= OWN_SHUTDOWN;
		stop_track_locked(a);
		if (a->owned & OWN_DEV) {
			ma_device_uninit(&a->dev);
			a->owned &= ~OWN_DEV;
		}
		if (a->owned & OWN_RB) {
			ma_pcm_rb_uninit(&a->rb);
			a->owned &= ~OWN_RB;
		}
	}
	ma_mutex_unlock(&a->ctrl_lock);
}

void lisc_audio_free(struct lisc_audio *a)
{
	if (!a)
		return;
	lisc_audio_shutdown(a);
	ma_event_uninit(&a->wake);
	ma_mutex_uninit(&a->ctrl_lock);
	free(a);
}

int lisc_audio_prepare(struct lisc_audio *a)
{
	ma_result res;

	if (!a)
		return (int)MA_INVALID_ARGS;
	ma_mutex_lock(&a->ctrl_lock);
	res = ensure_device_locked(a);
	ma_mutex_unlock(&a->ctrl_lock);
	return (int)res;
}

int lisc_audio_load(struct lisc_audio *a, const char *path,
		    const struct lisc_io *io, int fmt, int *ma_err)
{
	ma_result res = MA_SUCCESS;
	uint32_t rate;
	double dur;
	int stage = LISC_OK;
	int io_taken = 0;

	if (ma_err)
		*ma_err = (int)MA_SUCCESS;
	if (!a || (!path && (!io || !io->read)) || (path && !path[0])) {
		res = MA_INVALID_ARGS;
		stage = LISC_ERR_STATE;
		goto out_close_io;
	}

	ma_mutex_lock(&a->ctrl_lock);
	if (a->owned & OWN_SHUTDOWN) {
		res = MA_INVALID_OPERATION;
		stage = LISC_ERR_STATE;
		goto err_unlock;
	}

	stop_track_locked(a);
	res = ensure_device_locked(a);
	if (res != MA_SUCCESS) {
		stage = LISC_ERR_DEV;
		goto err_unlock;
	}

	rate = a->dev.sampleRate ? a->dev.sampleRate : AUDIO_RATE;
	io_taken = (path == NULL);
	res = open_decoder_locked(a, path, io, rate, fmt);
	if (res != MA_SUCCESS) {
		stage = LISC_ERR_DECODE;
		goto err_unlock;
	}
	a->owned |= OWN_DEC;
	dur = query_duration_fast(&a->dec, rate);

	ma_spinlock_lock(&a->audio_lock);
	ma_pcm_rb_reset(&a->rb);
	a->gen++;
	a->seek_serial++;
	a->frames_played = 0;
	a->seek_frame = 0;
	a->dur_secs = dur;
	a->rate = rate;
	a->state = ST_LOADED;
	ma_spinlock_unlock(&a->audio_lock);

	res = ma_thread_create(&a->thread, ma_thread_priority_normal, 0,
			       decode_loop, a, NULL);
	if (res != MA_SUCCESS) {
		stop_track_locked(a);
		stage = LISC_ERR_STATE;
		goto err_unlock;
	}
	a->owned |= OWN_THREAD;

err_unlock:
	ma_mutex_unlock(&a->ctrl_lock);
out_close_io:
	if (!io_taken && io && io->close)
		io->close(io->user);
	if (ma_err)
		*ma_err = (int)res;
	return stage;
}

int lisc_audio_seek(struct lisc_audio *a, double secs)
{
	int rc = -1;

	if (!a)
		return -1;
	ma_mutex_lock(&a->ctrl_lock);
	if (!(a->owned & OWN_SHUTDOWN)) {
		ma_spinlock_lock(&a->audio_lock);
		if (a->state & ST_LOADED) {
			uint32_t rate = a->rate ? a->rate : AUDIO_RATE;
			uint64_t target;

			if (secs < 0.0)
				secs = 0.0;
			if (a->dur_secs > 0.0 && secs > a->dur_secs)
				secs = a->dur_secs;
			target = (uint64_t)(secs * (double)rate);
			a->seek_frame = target;
			a->frames_played = target;
			a->seek_serial++;
			a->state = (a->state & ~(ST_ENDED | ST_DECODE_EOF)) |
				   ST_SEEK_PENDING;
			if (a->owned & OWN_RB)
				ma_pcm_rb_reset(&a->rb);
			rc = 0;
		}
		ma_spinlock_unlock(&a->audio_lock);
		if (rc == 0)
			ma_event_signal(&a->wake);
	}
	ma_mutex_unlock(&a->ctrl_lock);
	return rc;
}

int lisc_audio_toggle_pause(struct lisc_audio *a)
{
	int paused = -1;

	if (!a)
		return -1;
	ma_spinlock_lock(&a->audio_lock);
	if (a->state & ST_LOADED) {
		a->state ^= ST_PAUSED;
		paused = (a->state & ST_PAUSED) ? 1 : 0;
	}
	ma_spinlock_unlock(&a->audio_lock);
	return paused;
}

void lisc_audio_stop(struct lisc_audio *a)
{
	if (!a)
		return;
	ma_mutex_lock(&a->ctrl_lock);
	stop_track_locked(a);
	ma_mutex_unlock(&a->ctrl_lock);
}

void lisc_audio_set_volume(struct lisc_audio *a, double percent)
{
	double n;

	if (!a)
		return;
	if (percent < 0.0)
		percent = 0.0;
	if (percent > 130.0)
		percent = 130.0;
	n = percent / 100.0;

	ma_spinlock_lock(&a->audio_lock);
	a->gain = (float)(n * n * n); /* perceptual cubic curve */
	ma_spinlock_unlock(&a->audio_lock);
}

void lisc_audio_status(struct lisc_audio *a, struct lisc_status *out)
{
	if (!out)
		return;
	memset(out, 0, sizeof(*out));
	out->dur_secs = -1.0;
	if (!a)
		return;

	ma_spinlock_lock(&a->audio_lock);
	out->gen = a->gen;
	out->rate = a->rate;
	out->dur_secs = a->dur_secs;
	out->flags = a->state & (LISC_F_LOADED | LISC_F_PAUSED | LISC_F_ENDED);
	if (a->rate > 0)
		out->pos_secs = (double)a->frames_played / (double)a->rate;
	ma_spinlock_unlock(&a->audio_lock);
}

const char *lisc_audio_backend(struct lisc_audio *a)
{
	const char *name = "uninitialized";

	if (!a)
		return name;
	ma_mutex_lock(&a->ctrl_lock);
	if ((a->owned & OWN_DEV) && a->dev.pContext)
		name = ma_get_backend_name(a->dev.pContext->backend);
	ma_mutex_unlock(&a->ctrl_lock);
	return name;
}

int lisc_audio_probe_mem(const void *data, size_t len, int fmt,
			 struct lisc_probe *out)
{
	ma_decoder_config cfg = ma_decoder_config_init(ma_format_f32, 0, 0);
	ma_decoder dec;
	ma_result res;
	ma_uint32 ch = 0, rate = 0;
	ma_uint64 frames = 0;

	if (out)
		memset(out, 0, sizeof(*out));
	if (!data || len == 0)
		return (int)MA_INVALID_ARGS;

	cfg.encodingFormat = map_fmt(fmt);
	res = ma_decoder_init_memory(data, len, &cfg, &dec);
	if (res != MA_SUCCESS)
		return (int)res;

	ma_decoder_get_data_format(&dec, NULL, &ch, &rate, NULL, 0);
	ma_decoder_get_length_in_pcm_frames(&dec, &frames);
	ma_decoder_uninit(&dec);

	if (out) {
		out->rate = rate;
		out->channels = ch;
		out->frames = frames;
	}
	return (int)MA_SUCCESS;
}

const char *lisc_audio_errstr(int ma_err)
{
	return ma_result_description((ma_result)ma_err);
}
