/* Ngboom C interface.
 *
 * Threading
 *   - A handle must be used by one thread at a time. That includes the getters
 *     and ngboom_set_settings. Different handles are independent.
 *   - Real-time safe (no allocation, locks or I/O): ngboom_set_settings,
 *     ngboom_process, ngboom_latency_frames, ngboom_gain_reduction_db,
 *     ngboom_reset.
 *   - Not real-time safe: ngboom_create, ngboom_destroy.
 *   - To change settings from another thread, hand them to the audio thread
 *     with your host's own mechanism and call ngboom_set_settings there.
 *   - Functions without a handle may be called from any thread.
 *
 * No function lets a Rust panic escape. If one happens, the call and all later
 * calls on that handle return NGBOOM_ERR_INTERNAL until ngboom_reset; the
 * buffer of the failing call may be partly processed, later ones are untouched.
 */
#ifndef NGBOOM_H
#define NGBOOM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Compare with ngboom_abi_version() when loading the library dynamically. */
#define NGBOOM_ABI_VERSION 1u
#define NGBOOM_MAX_BANDS 31

/* Status codes. */
#define NGBOOM_OK 0
#define NGBOOM_ERR_NULL (-1)        /* a required pointer is NULL */
#define NGBOOM_ERR_INVALID (-2)     /* bad size, flag, layout, number or buffer */
#define NGBOOM_ERR_SAMPLE_RATE (-3) /* supported: 8000 to 384000 Hz */
#define NGBOOM_ERR_CHANNELS (-4)    /* supported: 1 to 8 */
#define NGBOOM_ERR_NOT_FOUND (-5)   /* no such preset */
#define NGBOOM_ERR_INTERNAL (-6)    /* caught panic, see above */

/* Values of eq_layout. */
#define NGBOOM_EQ_10 0u
#define NGBOOM_EQ_31 1u

typedef struct ngboom_engine ngboom_engine;

/* Fill with ngboom_settings_init first. Flags are 0 or 1. Finite gains outside
 * the range are clamped; NaN and infinity are rejected. Later versions only
 * append fields. */
typedef struct ngboom_settings {
    uint32_t size; /* sizeof(ngboom_settings) as the caller compiled it */
    uint32_t bypass;
    float preamp_db; /* -24 to 24, before the EQ */
    float boost_db;  /* 0 to 24, after the EQ and before the limiter */
    uint32_t eq_enabled;
    uint32_t eq_layout;
    float eq_gains_db[NGBOOM_MAX_BANDS]; /* -20 to 20; bands past the layout are ignored */
    uint32_t limiter_enabled;
    float ceiling_db; /* -12 to 0 dBFS */
} ngboom_settings;

uint32_t ngboom_abi_version(void);

/* On failure *out is NULL. */
int32_t ngboom_create(float sample_rate, uint32_t channels, ngboom_engine **out);
/* NULL is allowed. */
void ngboom_destroy(ngboom_engine *engine);

/* Writes the defaults. Pass sizeof(ngboom_settings). */
int32_t ngboom_settings_init(ngboom_settings *settings, size_t size);
/* On an error the previous settings stay active. Changes are smoothed. */
int32_t ngboom_set_settings(ngboom_engine *engine, const ngboom_settings *settings);

/* In place; the buffer holds frames * channels interleaved samples. */
int32_t ngboom_process(ngboom_engine *engine, float *interleaved, size_t frames);
/* Constant delay added by processing; 0 for NULL. */
uint32_t ngboom_latency_frames(const ngboom_engine *engine);
/* Current limiter gain reduction, 0 or negative; 0 for NULL. */
float ngboom_gain_reduction_db(const ngboom_engine *engine);
/* Clears audio history and finishes running gain changes; keeps the settings.
 * Call it after ngboom_set_settings to start with the new gains at once. */
int32_t ngboom_reset(ngboom_engine *engine);

size_t ngboom_preset_count(void);
/* Copy a preset's id or display name (UTF-8) into buf, truncated to fit and
 * always NUL-terminated when capacity > 0. Return the full length without the
 * NUL, or 0 if index is out of range. buf may be NULL to query the length. */
size_t ngboom_preset_id(size_t index, char *buf, size_t capacity);
size_t ngboom_preset_name(size_t index, char *buf, size_t capacity);
/* Sets the EQ gains for settings->eq_layout and enables the EQ. The id is
 * matched without regard to ASCII case. Other fields are unchanged. */
int32_t ngboom_preset_apply(const char *id, ngboom_settings *settings);

#ifdef __cplusplus
}
#endif

#endif
