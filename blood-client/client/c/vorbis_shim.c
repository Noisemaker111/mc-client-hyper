/* Thin C11 Ogg Vorbis PCM16 decoder shim (stb_vorbis v1.25). All waveform stats live in audio.blood. */
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#define STB_VORBIS_NO_STDIO
#define STB_VORBIS_NO_PUSHDATA_API
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunused-function"
#pragma clang diagnostic ignored "-Wunused-variable"
#pragma clang diagnostic ignored "-Wunused-parameter"
#pragma clang diagnostic ignored "-Wsign-compare"
#pragma clang diagnostic ignored "-Wmissing-field-initializers"
#pragma clang diagnostic ignored "-Wmaybe-uninitialized"
#pragma clang diagnostic ignored "-Wunknown-warning-option"
#pragma clang diagnostic ignored "-Wshadow"
#elif defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-variable"
#pragma GCC diagnostic ignored "-Wunused-parameter"
#pragma GCC diagnostic ignored "-Wsign-compare"
#pragma GCC diagnostic ignored "-Wmissing-field-initializers"
#pragma GCC diagnostic ignored "-Wmaybe-uninitialized"
#endif
#include "stb_vorbis.c"
#if defined(__clang__)
#pragma clang diagnostic pop
#elif defined(__GNUC__)
#pragma GCC diagnostic pop
#endif

static void write_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu); p[1] = (uint8_t)((v >> 8u) & 0xFFu);
    p[2] = (uint8_t)((v >> 16u) & 0xFFu); p[3] = (uint8_t)((v >> 24u) & 0xFFu);
}

int32_t mc_vorbis_decode_pcm16(const uint8_t *ogg, size_t ogg_len, uint8_t *out_pcm, size_t out_cap, uint8_t *out_meta, size_t meta_len) {
    if (!ogg || ogg_len < 32u || !out_meta || meta_len < 16u || ogg_len > 0x7FFFFFFFu) return -1;
    int ch = 0, sr = 0; short *pcm = NULL;
    int frames = stb_vorbis_decode_memory(ogg, (int)ogg_len, &ch, &sr, &pcm);
    if (frames <= 0 || !pcm || ch <= 0 || sr <= 0) { if (pcm) free(pcm); return -3; }
    size_t fb = (size_t)ch * 2u, mf = (out_pcm && fb) ? (out_cap / fb) : 0u;
    size_t wf = (size_t)frames < mf ? (size_t)frames : mf;
    if (out_pcm && wf > 0u) {
        for (size_t i = 0; i < wf * (size_t)ch; i++) {
            uint16_t u = (uint16_t)pcm[i];
            out_pcm[i * 2u] = (uint8_t)(u & 0xFFu); out_pcm[i * 2u + 1u] = (uint8_t)((u >> 8u) & 0xFFu);
        }
    }
    free(pcm);
    write_u32_le(out_meta, (uint32_t)sr); write_u32_le(out_meta + 4, (uint32_t)ch);
    write_u32_le(out_meta + 8, (uint32_t)wf); write_u32_le(out_meta + 12, (uint32_t)frames);
    return 0;
}
