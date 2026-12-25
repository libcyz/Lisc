#ifndef LISC_AUDIO_ENGINE_H
#define LISC_AUDIO_ENGINE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct lisc_audio;

enum lisc_fmt {
	LISC_FMT_AUTO = 0,
	LISC_FMT_MP3  = 1,
	LISC_FMT_FLAC = 2,
	LISC_FMT_WAV  = 3,
};

enum lisc_err {
	LISC_OK         = 0,
	LISC_ERR_DEV    = 1,
	LISC_ERR_DECODE = 2,
	LISC_ERR_STATE  = 3,
};

enum lisc_status_flag {
	LISC_F_LOADED = 1u << 0,
	LISC_F_PAUSED = 1u << 1,
	LISC_F_ENDED  = 1u << 2,
};

struct lisc_io {
	void *user;
	size_t (*read)(void *user, void *buf, size_t bytes);
	int (*seek)(void *user, int64_t offset, int whence);
	void (*close)(void *user);
};

struct lisc_status {
	uint64_t gen;
	double pos_secs;
	double dur_secs;
	uint32_t rate;
	uint32_t flags;
};

struct lisc_probe {
	uint32_t rate;
	uint32_t channels;
	uint64_t frames;
};

typedef void (*lisc_pcm_fn)(void *user, const float *mono,
			    uint32_t frames, uint32_t rate);

struct lisc_audio *lisc_audio_new(lisc_pcm_fn cb, void *user, int null_dev);
void lisc_audio_free(struct lisc_audio *a);
void lisc_audio_shutdown(struct lisc_audio *a);
int lisc_audio_prepare(struct lisc_audio *a);

/* Pass either path (local file) or io (takes ownership; closes on all paths). */
int lisc_audio_load(struct lisc_audio *a, const char *path,
		    const struct lisc_io *io, int fmt, int *ma_err);
int lisc_audio_seek(struct lisc_audio *a, double secs);
int lisc_audio_toggle_pause(struct lisc_audio *a);
void lisc_audio_stop(struct lisc_audio *a);
void lisc_audio_set_volume(struct lisc_audio *a, double percent);
void lisc_audio_status(struct lisc_audio *a, struct lisc_status *out);
const char *lisc_audio_backend(struct lisc_audio *a);

int lisc_audio_probe_mem(const void *data, size_t len, int fmt,
			 struct lisc_probe *out);
const char *lisc_audio_errstr(int ma_err);

#ifdef __cplusplus
}
#endif

#endif
