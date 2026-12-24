/*
 * lisc_audio: 基于 miniaudio 的本地解码播放引擎。
 * 解码线程通过 lisc_io 拉取字节流写入环形缓冲；音频线程无阻塞读取并推单声道 PCM 给可视化。
 */
#ifndef LISC_AUDIO_H
#define LISC_AUDIO_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct lisc_player lisc_player;

typedef struct lisc_io {
    void* user;
    size_t (*read)(void* user, void* buf, size_t bytes);
    int (*seek)(void* user, int64_t offset, int origin); /* 0=SET 1=CUR 2=END，成功返回 0 */
    int (*tell)(void* user, int64_t* cursor);            /* 成功返回 0 */
    void (*close)(void* user);                           /* 引擎结束使用该流时保证恰好调用一次 */
} lisc_io;

typedef void (*lisc_pcm_fn)(void* user, const float* mono, uint32_t frames, uint32_t sample_rate);

enum {
    LISC_FMT_AUTO = 0,
    LISC_FMT_MP3 = 1,
    LISC_FMT_FLAC = 2,
    LISC_FMT_WAV = 3
};

enum {
    LISC_OK = 0,
    LISC_ERR_DEVICE = 1,
    LISC_ERR_DECODE = 2,
    LISC_ERR_STATE = 3
};

typedef struct lisc_status {
    uint64_t generation;
    double position_secs;
    double duration_secs; /* < 0 表示未知 */
    uint32_t sample_rate;
    int32_t loaded;
    int32_t paused;
    int32_t ended;
    int32_t underrun;
} lisc_status;

typedef struct lisc_stream_info {
    uint32_t sample_rate;
    uint32_t channels;
    uint64_t frames;
} lisc_stream_info;

lisc_player* lisc_player_new(lisc_pcm_fn pcm_cb, void* pcm_user, int use_null_backend);
void lisc_player_free(lisc_player* p);
void lisc_player_shutdown(lisc_player* p);
int lisc_player_prepare(lisc_player* p);
int lisc_player_load(lisc_player* p, const lisc_io* io, int format_hint, int* ma_result_out);
int lisc_player_seek(lisc_player* p, double secs);
int lisc_player_toggle_pause(lisc_player* p); /* 返回新暂停状态，未加载返回 -1 */
void lisc_player_stop(lisc_player* p);
void lisc_player_set_volume(lisc_player* p, double percent);
void lisc_player_get_status(lisc_player* p, lisc_status* out);
const char* lisc_player_backend_name(lisc_player* p);
int lisc_probe_stream(const lisc_io* io, int format_hint, lisc_stream_info* out);
const char* lisc_result_description(int ma_result);

#ifdef __cplusplus
}
#endif

#endif
