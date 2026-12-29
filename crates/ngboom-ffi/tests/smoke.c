#include "ngboom.h"

#include <math.h>
#include <stdio.h>
#include <string.h>

#define CHECK(cond)                                                    \
    do {                                                               \
        if (!(cond)) {                                                 \
            fprintf(stderr, "smoke.c:%d: %s\n", __LINE__, #cond);      \
            return 1;                                                  \
        }                                                              \
    } while (0)

int main(void) {
    ngboom_engine *e = NULL;
    ngboom_settings s;
    float buf[512 * 2];
    char text[64];
    size_t i, n;

    CHECK(ngboom_abi_version() == NGBOOM_ABI_VERSION);
    CHECK(sizeof s == 156);
    CHECK(offsetof(ngboom_settings, eq_gains_db) == 24);
    CHECK(offsetof(ngboom_settings, ceiling_db) == 152);

    CHECK(ngboom_create(48000.0f, 2, NULL) == NGBOOM_ERR_NULL);
    CHECK(ngboom_create(48000.0f, 2, &e) == NGBOOM_OK && e != NULL);

    CHECK(ngboom_settings_init(NULL, sizeof s) == NGBOOM_ERR_NULL);
    CHECK(ngboom_settings_init(&s, 4) == NGBOOM_ERR_INVALID);
    CHECK(ngboom_settings_init(&s, sizeof s) == NGBOOM_OK);
    CHECK(s.size == sizeof s && s.limiter_enabled == 1 && s.eq_layout == NGBOOM_EQ_10);
    CHECK(s.ceiling_db == -1.0f);

    CHECK(ngboom_set_settings(e, NULL) == NGBOOM_ERR_NULL);
    CHECK(ngboom_set_settings(NULL, &s) == NGBOOM_ERR_NULL);
    s.eq_gains_db[30] = NAN; /* past the 10-band layout */
    CHECK(ngboom_set_settings(e, &s) == NGBOOM_OK);
    s.eq_gains_db[30] = 0.0f;
    s.eq_layout = 99;
    CHECK(ngboom_set_settings(e, &s) == NGBOOM_ERR_INVALID);
    s.eq_layout = NGBOOM_EQ_31;
    s.boost_db = 6.0f;
    CHECK(ngboom_set_settings(e, &s) == NGBOOM_OK);

    for (i = 0; i < 512 * 2; i++) buf[i] = (i / 2 % 64 < 32) ? 0.25f : -0.25f;
    CHECK(ngboom_process(e, buf, 512) == NGBOOM_OK);
    for (i = 0; i < 512 * 2; i++) CHECK(isfinite(buf[i]));
    CHECK(ngboom_process(e, NULL, 0) == NGBOOM_OK);
    CHECK(ngboom_process(e, NULL, 1) == NGBOOM_ERR_NULL);
    CHECK(ngboom_process(e, buf, SIZE_MAX) == NGBOOM_ERR_INVALID);
    CHECK(ngboom_process(e, buf, SIZE_MAX / 8) == NGBOOM_ERR_INVALID);
    CHECK(ngboom_process(e, (float *)(void *)((char *)buf + 1), 1) == NGBOOM_ERR_INVALID);

    CHECK(ngboom_latency_frames(e) < 48000);
    CHECK(ngboom_latency_frames(NULL) == 0);
    CHECK(ngboom_gain_reduction_db(e) <= 0.0f);
    CHECK(ngboom_reset(e) == NGBOOM_OK);

    CHECK(ngboom_preset_apply(NULL, &s) == NGBOOM_ERR_NULL);
    CHECK(ngboom_preset_apply("no such preset", &s) == NGBOOM_ERR_NOT_FOUND);
    n = ngboom_preset_count();
    for (i = 0; i < n; i++) {
        size_t len = ngboom_preset_id(i, NULL, 0);
        CHECK(len > 0 && len < sizeof text);
        CHECK(ngboom_preset_id(i, text, sizeof text) == len && strlen(text) == len);
        CHECK(ngboom_preset_apply(text, &s) == NGBOOM_OK);
        CHECK(ngboom_preset_apply(text, NULL) == NGBOOM_ERR_NULL);
        CHECK(ngboom_preset_name(i, text, 2) > 0 && strlen(text) == 1);
    }
    CHECK(ngboom_preset_id(n, text, sizeof text) == 0 && text[0] == '\0');

    ngboom_destroy(e);
    ngboom_destroy(NULL);
    return 0;
}
