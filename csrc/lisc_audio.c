/*
 * Lisc 原生 C 解码播放引擎（单头文件 miniaudio，仅启用设备输出与 MP3/FLAC/WAV 解码）。
 * 全局仅在 lisc_player_new/free 中做一次堆分配，切歌与解码过程零 malloc/free。
 */
#define MA_NO_ENCODING
#define MA_NO_GENERATION
#define MA_NO_NODE_GRAPH
#define MA_NO_ENGINE
#define MA_NO_RESOURCE_MANAGER

#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio.h"
#include "lisc_audio.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#define LISC_CHANNELS     2u
#define LISC_SAMPLE_RATE  44100u
#define LISC_RB_FRAMES    (LISC_SAMPLE_RATE * 1u)
#define LISC_DECODE_CHUNK 2048u
#define LISC_MONO_CHUNK   512u

struct lisc_player {
    ma_mutex ctrl_lock;
    ma_spinlock audio_lock;
    ma_event decode_wake;

    ma_device device;
    ma_pcm_rb rb;
    ma_decoder decoder;
    ma_thread decode_thread;
    lisc_io io;

    /* 复用固定解码缓冲，避免每次切歌反复 malloc/free。 */
    float decode_buf[LISC_DECODE_CHUNK * LISC_CHANNELS];

    int device_ready;
    int rb_ready;
    int has_decoder;
    int has_io;
    int has_decode_thread;
    int use_null_backend;
    int shutdown_done;

    /* 以下状态由 audio_lock 保护；seek_serial 用于丢弃跳转前残余的解码块。 */
    uint64_t generation;
    uint64_t frames_played;
    uint64_t seek_target_frame;
    uint64_t seek_serial;
    double duration_secs;
    uint32_t sample_rate;
    float gain;
    int32_t loaded;
    int32_t paused;
    int32_t ended;
    int32_t underrun;
    int32_t decode_eof;
    int32_t track_abort;
    int32_t seek_pending;

    lisc_pcm_fn pcm_cb;
    void* pcm_user;
};

static ma_encoding_format map_format(int hint)
{
    switch (hint) {
        case LISC_FMT_MP3:  return ma_encoding_format_mp3;
        case LISC_FMT_FLAC: return ma_encoding_format_flac;
        case LISC_FMT_WAV:  return ma_encoding_format_wav;
        default:            return ma_encoding_format_unknown;
    }
}

static ma_result io_on_read(ma_decoder* dec, void* buf, size_t bytes, size_t* bytes_read)
{
    const lisc_io* io = (const lisc_io*)dec->pUserData;
    if (bytes_read != NULL) {
        *bytes_read = 0;
    }
    if (io == NULL || io->read == NULL) {
        return MA_ERROR;
    }
    size_t n = io->read(io->user, buf, bytes);
    if (bytes_read != NULL) {
        *bytes_read = n;
    }
    return MA_SUCCESS;
}

static ma_result io_on_seek(ma_decoder* dec, ma_int64 offset, ma_seek_origin origin)
{
    const lisc_io* io = (const lisc_io*)dec->pUserData;
    if (io == NULL || io->seek == NULL) {
        return MA_NOT_IMPLEMENTED;
    }
    int whence = (origin == ma_seek_origin_start) ? 0
               : (origin == ma_seek_origin_current) ? 1
               : (origin == ma_seek_origin_end) ? 2 : -1;
    if (whence < 0) {
        return MA_INVALID_ARGS;
    }
    return io->seek(io->user, (int64_t)offset, whence) == 0 ? MA_SUCCESS : MA_ERROR;
}

static ma_result io_on_tell(ma_decoder* dec, ma_int64* cursor)
{
    const lisc_io* io = (const lisc_io*)dec->pUserData;
    int64_t pos = 0;
    if (cursor == NULL) {
        return MA_INVALID_ARGS;
    }
    if (io == NULL || io->tell == NULL) {
        return MA_NOT_IMPLEMENTED;
    }
    if (io->tell(io->user, &pos) != 0) {
        return MA_ERROR;
    }
    *cursor = (ma_int64)pos;
    return MA_SUCCESS;
}

/* 挂接 onTell 的解码器初始化，若指定格式失败则回退自动探测。 */
static ma_result init_decoder_with_fallback(
    const lisc_io* io,
    int format_hint,
    uint32_t channels,
    uint32_t sample_rate,
    ma_decoder* dec)
{
    ma_decoder_config cfg = ma_decoder_config_init(ma_format_f32, channels, sample_rate);
    ma_decoder_tell_proc tell_fn = (io != NULL && io->tell != NULL) ? io_on_tell : NULL;
    cfg.encodingFormat = map_format(format_hint);

    for (int attempt = 0; attempt < 2; ++attempt) {
        ma_decoder_config copy = ma_decoder_config_init_copy(&cfg);
        ma_result res = ma_decoder__preinit(io_on_read, io_on_seek, tell_fn, (void*)io, &copy, dec);
        if (res == MA_SUCCESS) {
            res = ma_decoder_init__internal(io_on_read, io_on_seek, (void*)io, &copy, dec);
        }
        if (res == MA_SUCCESS || cfg.encodingFormat == ma_encoding_format_unknown) {
            return res;
        }
        if (io->seek != NULL) {
            io->seek(io->user, 0, 0);
        }
        cfg.encodingFormat = ma_encoding_format_unknown;
    }
    return MA_ERROR;
}

static void close_io(lisc_io* io, int* has_io)
{
    if (*has_io) {
        void (*close_fn)(void*) = io->close;
        void* user = io->user;
        memset(io, 0, sizeof(*io));
        *has_io = 0;
        if (close_fn != NULL) {
            close_fn(user);
        }
    }
}

/* 音频设备实时回调：仅短暂自旋读取环形缓冲，在音量缩放前将单声道 PCM 推给可视化。 */
static void data_callback(ma_device* device, void* output, const void* input, ma_uint32 frame_count)
{
    lisc_player* p = (lisc_player*)device->pUserData;
    float* out = (float*)output;
    uint32_t copied = 0;
    float gain;
    uint32_t rate;
    int push_viz = 0;

    (void)input;
    if (p == NULL || out == NULL || frame_count == 0) {
        return;
    }

    ma_spinlock_lock(&p->audio_lock);
    gain = p->gain;
    rate = p->sample_rate > 0 ? p->sample_rate : LISC_SAMPLE_RATE;

    if (p->loaded && !p->paused && !p->ended && p->rb_ready) {
        while (copied < frame_count) {
            ma_uint32 want = frame_count - copied;
            void* src = NULL;
            if (ma_pcm_rb_acquire_read(&p->rb, &want, &src) != MA_SUCCESS || want == 0) {
                break;
            }
            memcpy(out + (size_t)copied * LISC_CHANNELS, src, (size_t)want * LISC_CHANNELS * sizeof(float));
            ma_pcm_rb_commit_read(&p->rb, want);
            copied += want;
        }
        p->frames_played += copied;
        if (copied < frame_count) {
            if (p->decode_eof && ma_pcm_rb_available_read(&p->rb) == 0) {
                p->ended = 1;
                p->underrun = 0;
            } else {
                p->underrun = 1;
            }
        } else {
            p->underrun = 0;
        }
        push_viz = (copied > 0 && p->pcm_cb != NULL);
    }
    ma_spinlock_unlock(&p->audio_lock);

    if (copied < frame_count) {
        memset(out + (size_t)copied * LISC_CHANNELS, 0,
               (size_t)(frame_count - copied) * LISC_CHANNELS * sizeof(float));
    }

    if (push_viz) {
        float mono[LISC_MONO_CHUNK];
        for (uint32_t off = 0; off < copied;) {
            uint32_t n = copied - off;
            if (n > LISC_MONO_CHUNK) {
                n = LISC_MONO_CHUNK;
            }
            for (uint32_t i = 0; i < n; ++i) {
                size_t idx = (size_t)(off + i) * LISC_CHANNELS;
                mono[i] = 0.5f * (out[idx] + out[idx + 1]);
            }
            p->pcm_cb(p->pcm_user, mono, n, rate);
            off += n;
        }
    }

    if (copied > 0 && fabsf(gain - 1.0f) > 1e-5f) {
        uint32_t n_samples = copied * LISC_CHANNELS;
        for (uint32_t i = 0; i < n_samples; ++i) {
            float v = out[i] * gain;
            if (gain > 1.0f) {
                v = v > 1.0f ? 1.0f : (v < -1.0f ? -1.0f : v);
            }
            out[i] = v;
        }
    }
}

/* 后台解码线程：持续解码并填充环形缓冲，响应 seek 与停止信号。 */
static ma_thread_result MA_THREADCALL decode_thread_fn(void* arg)
{
    lisc_player* p = (lisc_player*)arg;
    float* chunk = p->decode_buf;

    for (;;) {
        int abort_now = 0, do_seek = 0, at_eof = 0;
        uint64_t seek_target = 0, serial = 0;

        ma_spinlock_lock(&p->audio_lock);
        abort_now = p->track_abort;
        if (!abort_now) {
            serial = p->seek_serial;
            if (p->seek_pending) {
                do_seek = 1;
                seek_target = p->seek_target_frame;
                p->seek_pending = 0;
            } else {
                at_eof = p->decode_eof;
            }
        }
        ma_spinlock_unlock(&p->audio_lock);

        if (abort_now) {
            break;
        }
        if (do_seek) {
            ma_result sres = ma_decoder_seek_to_pcm_frame(&p->decoder, seek_target);
            ma_spinlock_lock(&p->audio_lock);
            if (!p->track_abort && p->seek_serial == serial) {
                ma_pcm_rb_reset(&p->rb);
                if (sres == MA_SUCCESS) {
                    p->frames_played = seek_target;
                    p->decode_eof = 0;
                    p->ended = 0;
                    p->underrun = 0;
                } else {
                    p->decode_eof = 1;
                }
            }
            ma_spinlock_unlock(&p->audio_lock);
            continue;
        }
        if (at_eof) {
            ma_event_wait(&p->decode_wake);
            continue;
        }

        ma_spinlock_lock(&p->audio_lock);
        ma_uint32 avail = ma_pcm_rb_available_write(&p->rb);
        ma_spinlock_unlock(&p->audio_lock);
        if (avail < LISC_DECODE_CHUNK) {
            ma_sleep(5);
            continue;
        }

        ma_uint64 frames_read = 0;
        ma_decoder_read_pcm_frames(&p->decoder, chunk, LISC_DECODE_CHUNK, &frames_read);
        if (frames_read == 0) {
            ma_spinlock_lock(&p->audio_lock);
            if (!p->track_abort && p->seek_serial == serial && !p->seek_pending) {
                p->decode_eof = 1;
            }
            ma_spinlock_unlock(&p->audio_lock);
            continue;
        }

        uint32_t written = 0, total = (uint32_t)frames_read;
        while (written < total) {
            int stale = 0;
            uint32_t pushed = 0;

            ma_spinlock_lock(&p->audio_lock);
            if (p->track_abort || p->seek_serial != serial || p->seek_pending) {
                stale = 1;
            } else {
                while (written < total) {
                    ma_uint32 cap = total - written;
                    void* dst = NULL;
                    if (ma_pcm_rb_acquire_write(&p->rb, &cap, &dst) != MA_SUCCESS || cap == 0) {
                        break;
                    }
                    memcpy(dst, chunk + (size_t)written * LISC_CHANNELS,
                           (size_t)cap * LISC_CHANNELS * sizeof(float));
                    ma_pcm_rb_commit_write(&p->rb, cap);
                    written += cap;
                    pushed += cap;
                }
            }
            ma_spinlock_unlock(&p->audio_lock);

            if (stale) {
                break;
            }
            if (written < total && pushed == 0) {
                ma_sleep(4);
            }
        }
    }
    return (ma_thread_result)0;
}

static void stop_track_locked(lisc_player* p)
{
    ma_spinlock_lock(&p->audio_lock);
    p->loaded = 0;
    p->paused = 0;
    p->ended = 0;
    p->underrun = 0;
    p->decode_eof = 0;
    p->seek_pending = 0;
    p->track_abort = 1;
    p->frames_played = 0;
    p->duration_secs = -1.0;
    ma_spinlock_unlock(&p->audio_lock);

    ma_event_signal(&p->decode_wake);

    if (p->has_decode_thread) {
        ma_thread_wait(&p->decode_thread);
        p->has_decode_thread = 0;
    }
    if (p->rb_ready) {
        ma_spinlock_lock(&p->audio_lock);
        ma_pcm_rb_reset(&p->rb);
        ma_spinlock_unlock(&p->audio_lock);
    }
    if (p->has_decoder) {
        ma_decoder_uninit(&p->decoder);
        p->has_decoder = 0;
    }
    close_io(&p->io, &p->has_io);
}

static ma_result ensure_device_locked(lisc_player* p)
{
    if (p->shutdown_done) {
        return MA_INVALID_OPERATION;
    }
    if (p->device_ready) {
        return MA_SUCCESS;
    }
    if (!p->rb_ready) {
        ma_result res = ma_pcm_rb_init(ma_format_f32, LISC_CHANNELS, LISC_RB_FRAMES, NULL, NULL, &p->rb);
        if (res != MA_SUCCESS) {
            return res;
        }
        p->rb_ready = 1;
    }

    ma_device_config cfg = ma_device_config_init(ma_device_type_playback);
    cfg.playback.format = ma_format_f32;
    cfg.playback.channels = LISC_CHANNELS;
    cfg.sampleRate = LISC_SAMPLE_RATE;
    /* 16ms×2=32ms 缓冲：高于 PipeWire 易爆音阈值，同时避免默认 75ms 突发回调导致频谱卡顿 */
    cfg.periodSizeInMilliseconds = 16;
    cfg.periods = 2;
    cfg.dataCallback = data_callback;
    cfg.pUserData = p;

    ma_result res;
    if (p->use_null_backend) {
        ma_backend backends[1] = { ma_backend_null };
        res = ma_device_init_ex(backends, 1, NULL, &cfg, &p->device);
    } else {
        res = ma_device_init(NULL, &cfg, &p->device);
    }
    if (res != MA_SUCCESS) {
        return res;
    }

    ma_spinlock_lock(&p->audio_lock);
    p->sample_rate = p->device.sampleRate > 0 ? p->device.sampleRate : LISC_SAMPLE_RATE;
    ma_spinlock_unlock(&p->audio_lock);

    res = ma_device_start(&p->device);
    if (res != MA_SUCCESS) {
        ma_device_uninit(&p->device);
        return res;
    }
    p->device_ready = 1;
    return MA_SUCCESS;
}

lisc_player* lisc_player_new(lisc_pcm_fn pcm_cb, void* pcm_user, int use_null_backend)
{
    lisc_player* p = (lisc_player*)calloc(1, sizeof(lisc_player));
    if (p == NULL) {
        return NULL;
    }
    if (ma_mutex_init(&p->ctrl_lock) != MA_SUCCESS) {
        free(p);
        return NULL;
    }
    if (ma_event_init(&p->decode_wake) != MA_SUCCESS) {
        ma_mutex_uninit(&p->ctrl_lock);
        free(p);
        return NULL;
    }
    p->use_null_backend = use_null_backend ? 1 : 0;
    p->pcm_cb = pcm_cb;
    p->pcm_user = pcm_user;
    p->duration_secs = -1.0;
    p->gain = 1.0f;
    return p;
}

void lisc_player_shutdown(lisc_player* p)
{
    if (p == NULL) {
        return;
    }
    ma_mutex_lock(&p->ctrl_lock);
    if (!p->shutdown_done) {
        p->shutdown_done = 1;
        stop_track_locked(p);
        if (p->device_ready) {
            ma_device_uninit(&p->device);
            p->device_ready = 0;
        }
        if (p->rb_ready) {
            ma_pcm_rb_uninit(&p->rb);
            p->rb_ready = 0;
        }
    }
    ma_mutex_unlock(&p->ctrl_lock);
}

void lisc_player_free(lisc_player* p)
{
    if (p == NULL) {
        return;
    }
    lisc_player_shutdown(p);
    ma_event_uninit(&p->decode_wake);
    ma_mutex_uninit(&p->ctrl_lock);
    free(p);
}

int lisc_player_prepare(lisc_player* p)
{
    if (p == NULL) {
        return (int)MA_INVALID_ARGS;
    }
    ma_mutex_lock(&p->ctrl_lock);
    ma_result res = ensure_device_locked(p);
    ma_mutex_unlock(&p->ctrl_lock);
    return (int)res;
}

/* 加载并启动新曲目解码；无论成功或失败，io->close 最终只调用一次。 */
int lisc_player_load(lisc_player* p, const lisc_io* io, int format_hint, int* ma_result_out)
{
    ma_result res = MA_SUCCESS;
    int stage = LISC_OK;

    if (ma_result_out != NULL) {
        *ma_result_out = (int)MA_SUCCESS;
    }
    if (p == NULL || io == NULL || io->read == NULL) {
        if (io != NULL && io->close != NULL) {
            io->close(io->user);
        }
        if (ma_result_out != NULL) {
            *ma_result_out = (int)MA_INVALID_ARGS;
        }
        return LISC_ERR_STATE;
    }

    ma_mutex_lock(&p->ctrl_lock);
    if (p->shutdown_done) {
        res = MA_INVALID_OPERATION;
        stage = LISC_ERR_STATE;
        goto fail_unowned;
    }

    stop_track_locked(p);
    res = ensure_device_locked(p);
    if (res != MA_SUCCESS) {
        stage = LISC_ERR_DEVICE;
        goto fail_unowned;
    }

    p->io = *io;
    p->has_io = 1;

    uint32_t out_rate = p->device.sampleRate > 0 ? p->device.sampleRate : LISC_SAMPLE_RATE;
    res = init_decoder_with_fallback(&p->io, format_hint, LISC_CHANNELS, out_rate, &p->decoder);
    if (res != MA_SUCCESS) {
        close_io(&p->io, &p->has_io);
        stage = LISC_ERR_DECODE;
        goto fail_locked;
    }
    p->has_decoder = 1;

    /* MP3 获取帧数需全流扫描会拖慢网络起播，仅对 O(1) 头的 WAV/FLAC 读取时长。 */
    double dur = -1.0;
    if (p->decoder.pBackendVTable != &g_ma_decoding_backend_vtable_mp3) {
        ma_uint64 total_frames = 0;
        if (ma_decoder_get_length_in_pcm_frames(&p->decoder, &total_frames) == MA_SUCCESS &&
            total_frames > 0 && out_rate > 0) {
            dur = (double)total_frames / (double)out_rate;
        }
    }

    ma_spinlock_lock(&p->audio_lock);
    ma_pcm_rb_reset(&p->rb);
    p->generation += 1;
    p->frames_played = 0;
    p->duration_secs = dur;
    p->sample_rate = out_rate;
    p->loaded = 1;
    p->paused = 0;
    p->ended = 0;
    p->underrun = 0;
    p->decode_eof = 0;
    p->track_abort = 0;
    p->seek_pending = 0;
    p->seek_target_frame = 0;
    p->seek_serial += 1;
    ma_spinlock_unlock(&p->audio_lock);

    res = ma_thread_create(&p->decode_thread, ma_thread_priority_normal, 0, decode_thread_fn, p, NULL);
    if (res != MA_SUCCESS) {
        stop_track_locked(p);
        stage = LISC_ERR_STATE;
        goto fail_locked;
    }
    p->has_decode_thread = 1;
    ma_mutex_unlock(&p->ctrl_lock);
    return LISC_OK;

fail_unowned:
    ma_mutex_unlock(&p->ctrl_lock);
    if (io->close != NULL) {
        io->close(io->user);
    }
    if (ma_result_out != NULL) {
        *ma_result_out = (int)res;
    }
    return stage;

fail_locked:
    ma_mutex_unlock(&p->ctrl_lock);
    if (ma_result_out != NULL) {
        *ma_result_out = (int)res;
    }
    return stage;
}

int lisc_player_seek(lisc_player* p, double secs)
{
    if (p == NULL) {
        return -1;
    }
    ma_mutex_lock(&p->ctrl_lock);
    if (!p->loaded || p->shutdown_done) {
        ma_mutex_unlock(&p->ctrl_lock);
        return -1;
    }
    if (secs < 0.0) {
        secs = 0.0;
    }
    if (p->duration_secs > 0.0 && secs > p->duration_secs) {
        secs = p->duration_secs;
    }

    ma_spinlock_lock(&p->audio_lock);
    uint32_t rate = p->sample_rate > 0 ? p->sample_rate : LISC_SAMPLE_RATE;
    uint64_t target_frame = (uint64_t)(secs * (double)rate);
    p->seek_target_frame = target_frame;
    p->seek_pending = 1;
    p->seek_serial += 1;
    p->frames_played = target_frame;
    p->ended = 0;
    p->decode_eof = 0;
    p->underrun = 0;
    if (p->rb_ready) {
        ma_pcm_rb_reset(&p->rb);
    }
    ma_spinlock_unlock(&p->audio_lock);

    ma_event_signal(&p->decode_wake);
    ma_mutex_unlock(&p->ctrl_lock);
    return 0;
}

int lisc_player_toggle_pause(lisc_player* p)
{
    int next = -1;
    if (p == NULL) {
        return -1;
    }
    ma_spinlock_lock(&p->audio_lock);
    if (p->loaded) {
        p->paused = p->paused ? 0 : 1;
        next = p->paused;
    }
    ma_spinlock_unlock(&p->audio_lock);
    return next;
}

void lisc_player_stop(lisc_player* p)
{
    if (p == NULL) {
        return;
    }
    ma_mutex_lock(&p->ctrl_lock);
    stop_track_locked(p);
    ma_mutex_unlock(&p->ctrl_lock);
}

void lisc_player_set_volume(lisc_player* p, double percent)
{
    if (p == NULL) {
        return;
    }
    if (percent < 0.0) percent = 0.0;
    if (percent > 130.0) percent = 130.0;
    double norm = percent / 100.0;
    float gain = (float)(norm * norm * norm); /* 立方音量曲线，与 mpv 听感一致 */

    ma_spinlock_lock(&p->audio_lock);
    p->gain = gain;
    ma_spinlock_unlock(&p->audio_lock);
}

void lisc_player_get_status(lisc_player* p, lisc_status* out)
{
    if (out == NULL) {
        return;
    }
    memset(out, 0, sizeof(*out));
    out->duration_secs = -1.0;
    if (p == NULL) {
        return;
    }

    ma_spinlock_lock(&p->audio_lock);
    out->generation = p->generation;
    out->sample_rate = p->sample_rate;
    out->duration_secs = p->duration_secs;
    out->loaded = p->loaded;
    out->paused = p->paused;
    out->ended = p->ended;
    out->underrun = p->underrun;
    if (p->sample_rate > 0) {
        out->position_secs = (double)p->frames_played / (double)p->sample_rate;
    }
    ma_spinlock_unlock(&p->audio_lock);
}

const char* lisc_player_backend_name(lisc_player* p)
{
    const char* name = "uninitialized";
    if (p == NULL) {
        return name;
    }
    ma_mutex_lock(&p->ctrl_lock);
    if (p->device_ready && p->device.pContext != NULL) {
        name = ma_get_backend_name(p->device.pContext->backend);
    }
    ma_mutex_unlock(&p->ctrl_lock);
    return name;
}

/* 解码统计整段流的原始采样率、声道与总帧数，全程使用栈缓冲，零堆分配。 */
int lisc_probe_stream(const lisc_io* io, int format_hint, lisc_stream_info* out)
{
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (io == NULL || io->read == NULL) {
        if (io != NULL && io->close != NULL) {
            io->close(io->user);
        }
        return (int)MA_INVALID_ARGS;
    }

    lisc_io owned = *io;
    int has_io = 1;
    ma_decoder dec;
    ma_result res = init_decoder_with_fallback(&owned, format_hint, 0, 0, &dec);
    if (res != MA_SUCCESS) {
        close_io(&owned, &has_io);
        return (int)res;
    }

    ma_format fmt = ma_format_unknown;
    ma_uint32 ch = 0, rate = 0;
    ma_decoder_get_data_format(&dec, &fmt, &ch, &rate, NULL, 0);
    if (ch == 0) {
        ch = 2;
    }

    float scratch[2048];
    ma_uint64 step = 2048u / ch;
    if (step == 0) {
        step = 1;
    }
    uint64_t total_frames = 0;
    for (;;) {
        ma_uint64 got = 0;
        ma_decoder_read_pcm_frames(&dec, scratch, step, &got);
        if (got == 0) {
            break;
        }
        total_frames += got;
    }

    ma_decoder_uninit(&dec);
    close_io(&owned, &has_io);

    if (out != NULL) {
        out->sample_rate = rate;
        out->channels = ch;
        out->frames = total_frames;
    }
    return (int)MA_SUCCESS;
}

const char* lisc_result_description(int ma_result_code)
{
    return ma_result_description((ma_result)ma_result_code);
}
