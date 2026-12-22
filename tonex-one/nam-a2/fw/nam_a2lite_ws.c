/* Weight-stationary Cortex-M7 VLDMIA NAM A2-Lite engine v2 (drop-in for nam_a2lite.h).
 * SPDX-License-Identifier: MIT
 *
 * v2 improvements over v1 (f4769bb):
 *   - Single fused layer loop inside nam_a2lite_process (1x vpush {d8-d15} per block instead of 23x).
 *   - Cold setup functions placed in .text.boot (keeps ~2.4 KB of init/loader out of ITCM).
 *   - Pipeline-scheduled ws_pair2f_m7 (vldmia [z] before [pa], pre-load pb[0..1] into s30-s31).
 *   - Layer 0 ws_post2f_first_m7 skips memset(head) + head load/add.
 *   - Fused head seed (pass 0) + fused head_scale output write (pass 3). */

#include "../deps/tone3000-embedded/engines/cortex-m7/a2lite/nam_a2lite.h"
#include "nam_loader.h"
#include <string.h>

#if defined(__GNUC__) && defined(__ARM_ARCH_7EM__) && defined(__ARM_FEATURE_FMA) && defined(__thumb2__)
#define NAM_WS_M7_ASM 1
#define NAM_WS_SETUP_SEC __attribute__((section(".text.boot"), optimize("Os")))
#else
#define NAM_WS_M7_ASM 0
#define NAM_WS_SETUP_SEC
#endif

#if defined(__GNUC__)
#define NAM_WS_INL static inline __attribute__((always_inline))
#else
#define NAM_WS_INL static inline
#endif

#define NAM_WS_SLOPE 0.01f

NAM_WS_INL void ws_copy_cols(float *dst, const float *src, unsigned cols) {
#if NAM_WS_M7_ASM
    if (cols >= 2u) {
        unsigned n2 = cols >> 1;
        __asm__ volatile(
            "1:\n\t"
            "vldmia %[s]!, {s0-s5}\n\t"
            "vstmia %[d]!, {s0-s5}\n\t"
            "subs %[n], %[n], #1\n\t"
            "bne 1b\n\t"
            : [d] "+r"(dst), [s] "+r"(src), [n] "+r"(n2)
            :
            : "s0", "s1", "s2", "s3", "s4", "s5", "cc", "memory");
        if (cols & 1u) {
            __asm__ volatile(
                "vldmia %[s]!, {s0-s2}\n\t"
                "vstmia %[d]!, {s0-s2}\n\t"
                : [d] "+r"(dst), [s] "+r"(src)
                :
                : "s0", "s1", "s2", "memory");
        }
        return;
    }
    if (cols) {
        __asm__ volatile(
            "vldmia %[s]!, {s0-s2}\n\t"
            "vstmia %[d]!, {s0-s2}\n\t"
            : [d] "+r"(dst), [s] "+r"(src)
            :
            : "s0", "s1", "s2", "memory");
    }
#else
    for (unsigned i = 0; i < cols * 3u; i++) dst[i] = src[i];
#endif
}

NAM_WS_INL void ws_ring_fix(float *ring, unsigned cols, unsigned base, unsigned n) {
    unsigned e = base + n;
    if (e > cols) {
        ws_copy_cols(ring, ring + (size_t)cols * 3u, e - cols);
    }
    if (base < (unsigned)NAM_A2LITE_MAX_BUFFER_SIZE) {
        unsigned hi = (e < (unsigned)NAM_A2LITE_MAX_BUFFER_SIZE) ? e : (unsigned)NAM_A2LITE_MAX_BUFFER_SIZE;
        ws_copy_cols(ring + (size_t)(cols + base) * 3u, ring + (size_t)base * 3u, hi - base);
    }
}

#if NAM_WS_M7_ASM
NAM_WS_INL void ws_seed2f_m7(float *z, const float *cm, const float *x, unsigned n2) {
    __asm__ volatile(
        "vldmia %[cm], {s0-s5}\n\t"
        "1:\n\t"
        "vldmia %[x]!, {s6-s7}\n\t"
        "vmov.f32 s8, s0\n\t"
        "vmov.f32 s11, s0\n\t"
        "vmov.f32 s9, s1\n\t"
        "vmov.f32 s12, s1\n\t"
        "vmov.f32 s10, s2\n\t"
        "vmov.f32 s13, s2\n\t"
        "vfma.f32 s8, s3, s6\n\t"
        "vfma.f32 s11, s3, s7\n\t"
        "vfma.f32 s9, s4, s6\n\t"
        "vfma.f32 s12, s4, s7\n\t"
        "vfma.f32 s10, s5, s6\n\t"
        "vfma.f32 s13, s5, s7\n\t"
        "vstmia %[z]!, {s8-s13}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [x] "+r"(x), [n] "+r"(n2)
        : [cm] "r"(cm)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "cc", "memory");
}

NAM_WS_INL void ws_pair2f_m7(float *z, const float *w, const float *pa, const float *pb, unsigned n2) {
    __asm__ volatile(
        "vldmia %[w], {s0-s17}\n\t"
        "1:\n\t"
        "vldmia %[pa]!, {s24-s29}\n\t"
        "vldmia %[z], {s18-s23}\n\t"
        "vfma.f32 s18, s0, s24\n\t"
        "vfma.f32 s21, s0, s27\n\t"
        "vfma.f32 s19, s1, s24\n\t"
        "vfma.f32 s22, s1, s27\n\t"
        "vfma.f32 s20, s2, s24\n\t"
        "vfma.f32 s23, s2, s27\n\t"
        "vfma.f32 s18, s3, s25\n\t"
        "vfma.f32 s21, s3, s28\n\t"
        "vfma.f32 s19, s4, s25\n\t"
        "vfma.f32 s22, s4, s28\n\t"
        "vfma.f32 s20, s5, s25\n\t"
        "vfma.f32 s23, s5, s28\n\t"
        "vfma.f32 s18, s6, s26\n\t"
        "vfma.f32 s21, s6, s29\n\t"
        "vfma.f32 s19, s7, s26\n\t"
        "vfma.f32 s22, s7, s29\n\t"
        "vfma.f32 s20, s8, s26\n\t"
        "vfma.f32 s23, s8, s29\n\t"
        "vldmia %[pb]!, {s24-s29}\n\t"
        "vfma.f32 s18, s9, s24\n\t"
        "vfma.f32 s21, s9, s27\n\t"
        "vfma.f32 s19, s10, s24\n\t"
        "vfma.f32 s22, s10, s27\n\t"
        "vfma.f32 s20, s11, s24\n\t"
        "vfma.f32 s23, s11, s27\n\t"
        "vfma.f32 s18, s12, s25\n\t"
        "vfma.f32 s21, s12, s28\n\t"
        "vfma.f32 s19, s13, s25\n\t"
        "vfma.f32 s22, s13, s28\n\t"
        "vfma.f32 s20, s14, s25\n\t"
        "vfma.f32 s23, s14, s28\n\t"
        "vfma.f32 s18, s15, s26\n\t"
        "vfma.f32 s21, s15, s29\n\t"
        "vfma.f32 s19, s16, s26\n\t"
        "vfma.f32 s22, s16, s29\n\t"
        "vfma.f32 s20, s17, s26\n\t"
        "vfma.f32 s23, s17, s29\n\t"
        "vstmia %[z]!, {s18-s23}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [pa] "+r"(pa), [pb] "+r"(pb), [n] "+r"(n2)
        : [w] "r"(w)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "cc", "memory");
}

NAM_WS_INL void ws_tap2f_m7(float *z, const float *w, const float *pa, unsigned n2) {
    __asm__ volatile(
        "vldmia %[w], {s0-s8}\n\t"
        "1:\n\t"
        "vldmia %[z], {s18-s23}\n\t"
        "vldmia %[pa]!, {s24-s29}\n\t"
        "vfma.f32 s18, s0, s24\n\t"
        "vfma.f32 s21, s0, s27\n\t"
        "vfma.f32 s19, s1, s24\n\t"
        "vfma.f32 s22, s1, s27\n\t"
        "vfma.f32 s20, s2, s24\n\t"
        "vfma.f32 s23, s2, s27\n\t"
        "vfma.f32 s18, s3, s25\n\t"
        "vfma.f32 s21, s3, s28\n\t"
        "vfma.f32 s19, s4, s25\n\t"
        "vfma.f32 s22, s4, s28\n\t"
        "vfma.f32 s20, s5, s25\n\t"
        "vfma.f32 s23, s5, s28\n\t"
        "vfma.f32 s18, s6, s26\n\t"
        "vfma.f32 s21, s6, s29\n\t"
        "vfma.f32 s19, s7, s26\n\t"
        "vfma.f32 s22, s7, s29\n\t"
        "vfma.f32 s20, s8, s26\n\t"
        "vfma.f32 s23, s8, s29\n\t"
        "vstmia %[z]!, {s18-s23}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [pa] "+r"(pa), [n] "+r"(n2)
        : [w] "r"(w)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "cc", "memory");
}

/* Layer 0 post: writes activation directly to head (no memset(head), no head read/add). */
NAM_WS_INL void ws_post2f_first_m7(const float *z, float *head, const float *li, float *lo, const float *k, unsigned n2) {
    __asm__ volatile(
        "vldmia %[k], {s0-s11}\n\t"
        "vmov.f32 s12, %[slope]\n\t"
        "1:\n\t"
        "vldmia %[z]!, {s13-s18}\n\t"
        "vmul.f32 s19, s13, s12\n\t"
        "vmul.f32 s22, s16, s12\n\t"
        "vmul.f32 s20, s14, s12\n\t"
        "vmul.f32 s23, s17, s12\n\t"
        "vmul.f32 s21, s15, s12\n\t"
        "vmul.f32 s24, s18, s12\n\t"
        "vmaxnm.f32 s13, s13, s19\n\t"
        "vmaxnm.f32 s16, s16, s22\n\t"
        "vmaxnm.f32 s14, s14, s20\n\t"
        "vmaxnm.f32 s17, s17, s23\n\t"
        "vmaxnm.f32 s15, s15, s21\n\t"
        "vmaxnm.f32 s18, s18, s24\n\t"
        "vmov.f32 s25, s9\n\t"
        "vmov.f32 s28, s9\n\t"
        "vmov.f32 s26, s10\n\t"
        "vmov.f32 s29, s10\n\t"
        "vmov.f32 s27, s11\n\t"
        "vmov.f32 s30, s11\n\t"
        "vstmia %[h]!, {s13-s18}\n\t"
        "vldmia %[li]!, {s19-s24}\n\t"
        "vfma.f32 s25, s0, s13\n\t"
        "vfma.f32 s28, s0, s16\n\t"
        "vfma.f32 s26, s1, s13\n\t"
        "vfma.f32 s29, s1, s16\n\t"
        "vfma.f32 s27, s2, s13\n\t"
        "vfma.f32 s30, s2, s16\n\t"
        "vfma.f32 s25, s3, s14\n\t"
        "vfma.f32 s28, s3, s17\n\t"
        "vfma.f32 s26, s4, s14\n\t"
        "vfma.f32 s29, s4, s17\n\t"
        "vfma.f32 s27, s5, s14\n\t"
        "vfma.f32 s30, s5, s17\n\t"
        "vfma.f32 s25, s6, s15\n\t"
        "vfma.f32 s28, s6, s18\n\t"
        "vfma.f32 s26, s7, s15\n\t"
        "vfma.f32 s29, s7, s18\n\t"
        "vfma.f32 s27, s8, s15\n\t"
        "vfma.f32 s30, s8, s18\n\t"
        "vadd.f32 s19, s19, s25\n\t"
        "vadd.f32 s22, s22, s28\n\t"
        "vadd.f32 s20, s20, s26\n\t"
        "vadd.f32 s23, s23, s29\n\t"
        "vadd.f32 s21, s21, s27\n\t"
        "vadd.f32 s24, s24, s30\n\t"
        "vstmia %[lo]!, {s19-s24}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [h] "+r"(head), [li] "+r"(li), [lo] "+r"(lo), [n] "+r"(n2)
        : [k] "r"(k), [slope] "t"(NAM_WS_SLOPE)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "s30", "cc", "memory");
}

NAM_WS_INL void ws_post2f_m7(const float *z, float *head, const float *li, float *lo, const float *k, unsigned n2) {
    __asm__ volatile(
        "vldmia %[k], {s0-s11}\n\t"
        "vmov.f32 s12, %[slope]\n\t"
        "1:\n\t"
        "vldmia %[z]!, {s13-s18}\n\t"
        "vmul.f32 s19, s13, s12\n\t"
        "vmul.f32 s22, s16, s12\n\t"
        "vmul.f32 s20, s14, s12\n\t"
        "vmul.f32 s23, s17, s12\n\t"
        "vmul.f32 s21, s15, s12\n\t"
        "vmul.f32 s24, s18, s12\n\t"
        "vmaxnm.f32 s13, s13, s19\n\t"
        "vmaxnm.f32 s16, s16, s22\n\t"
        "vmaxnm.f32 s14, s14, s20\n\t"
        "vmaxnm.f32 s17, s17, s23\n\t"
        "vmaxnm.f32 s15, s15, s21\n\t"
        "vmaxnm.f32 s18, s18, s24\n\t"
        "vldmia %[h], {s19-s24}\n\t"
        "vmov.f32 s25, s9\n\t"
        "vmov.f32 s28, s9\n\t"
        "vmov.f32 s26, s10\n\t"
        "vmov.f32 s29, s10\n\t"
        "vmov.f32 s27, s11\n\t"
        "vmov.f32 s30, s11\n\t"
        "vadd.f32 s19, s19, s13\n\t"
        "vadd.f32 s22, s22, s16\n\t"
        "vadd.f32 s20, s20, s14\n\t"
        "vadd.f32 s23, s23, s17\n\t"
        "vadd.f32 s21, s21, s15\n\t"
        "vadd.f32 s24, s24, s18\n\t"
        "vfma.f32 s25, s0, s13\n\t"
        "vfma.f32 s28, s0, s16\n\t"
        "vfma.f32 s26, s1, s13\n\t"
        "vfma.f32 s29, s1, s16\n\t"
        "vfma.f32 s27, s2, s13\n\t"
        "vfma.f32 s30, s2, s16\n\t"
        "vstmia %[h]!, {s19-s24}\n\t"
        "vfma.f32 s25, s3, s14\n\t"
        "vfma.f32 s28, s3, s17\n\t"
        "vfma.f32 s26, s4, s14\n\t"
        "vfma.f32 s29, s4, s17\n\t"
        "vfma.f32 s27, s5, s14\n\t"
        "vfma.f32 s30, s5, s17\n\t"
        "vldmia %[li]!, {s19-s24}\n\t"
        "vfma.f32 s25, s6, s15\n\t"
        "vfma.f32 s28, s6, s18\n\t"
        "vfma.f32 s26, s7, s15\n\t"
        "vfma.f32 s29, s7, s18\n\t"
        "vfma.f32 s27, s8, s15\n\t"
        "vfma.f32 s30, s8, s18\n\t"
        "vadd.f32 s19, s19, s25\n\t"
        "vadd.f32 s22, s22, s28\n\t"
        "vadd.f32 s20, s20, s26\n\t"
        "vadd.f32 s23, s23, s29\n\t"
        "vadd.f32 s21, s21, s27\n\t"
        "vadd.f32 s24, s24, s30\n\t"
        "vstmia %[lo]!, {s19-s24}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [h] "+r"(head), [li] "+r"(li), [lo] "+r"(lo), [n] "+r"(n2)
        : [k] "r"(k), [slope] "t"(NAM_WS_SLOPE)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "s30", "cc", "memory");
}

NAM_WS_INL void ws_post2f_last_m7(const float *z, float *head, unsigned n2) {
    __asm__ volatile(
        "vmov.f32 s12, %[slope]\n\t"
        "1:\n\t"
        "vldmia %[z]!, {s13-s18}\n\t"
        "vmul.f32 s19, s13, s12\n\t"
        "vmul.f32 s22, s16, s12\n\t"
        "vmul.f32 s20, s14, s12\n\t"
        "vmul.f32 s23, s17, s12\n\t"
        "vmul.f32 s21, s15, s12\n\t"
        "vmul.f32 s24, s18, s12\n\t"
        "vmaxnm.f32 s13, s13, s19\n\t"
        "vmaxnm.f32 s16, s16, s22\n\t"
        "vmaxnm.f32 s14, s14, s20\n\t"
        "vmaxnm.f32 s17, s17, s23\n\t"
        "vmaxnm.f32 s15, s15, s21\n\t"
        "vmaxnm.f32 s18, s18, s24\n\t"
        "vldmia %[h], {s19-s24}\n\t"
        "vadd.f32 s19, s19, s13\n\t"
        "vadd.f32 s22, s22, s16\n\t"
        "vadd.f32 s20, s20, s14\n\t"
        "vadd.f32 s23, s23, s17\n\t"
        "vadd.f32 s21, s21, s15\n\t"
        "vadd.f32 s24, s24, s18\n\t"
        "vstmia %[h]!, {s19-s24}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [z] "+r"(z), [h] "+r"(head), [n] "+r"(n2)
        : [slope] "t"(NAM_WS_SLOPE)
        : "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "cc", "memory");
}

/* Head pass 0: seeds directly from head bias hb (no vldmia [acc]). */
NAM_WS_INL void ws_head4_2f_seed_m7(float *acc, const float *hw, const float *hbuf, float hb, unsigned n2) {
    __asm__ volatile(
        "vldmia %[w], {s0-s11}\n\t"
        "vmov.f32 s29, %[hb]\n\t"
        "1:\n\t"
        "vldmia %[hb_p], {s14-s28}\n\t"
        "vmov.f32 s12, s29\n\t"
        "vmov.f32 s13, s29\n\t"
        "add %[hb_p], %[hb_p], #24\n\t"
        "vfma.f32 s12, s0, s14\n\t"
        "vfma.f32 s13, s0, s17\n\t"
        "vfma.f32 s12, s1, s15\n\t"
        "vfma.f32 s13, s1, s18\n\t"
        "vfma.f32 s12, s2, s16\n\t"
        "vfma.f32 s13, s2, s19\n\t"
        "vfma.f32 s12, s3, s17\n\t"
        "vfma.f32 s13, s3, s20\n\t"
        "vfma.f32 s12, s4, s18\n\t"
        "vfma.f32 s13, s4, s21\n\t"
        "vfma.f32 s12, s5, s19\n\t"
        "vfma.f32 s13, s5, s22\n\t"
        "vfma.f32 s12, s6, s20\n\t"
        "vfma.f32 s13, s6, s23\n\t"
        "vfma.f32 s12, s7, s21\n\t"
        "vfma.f32 s13, s7, s24\n\t"
        "vfma.f32 s12, s8, s22\n\t"
        "vfma.f32 s13, s8, s25\n\t"
        "vfma.f32 s12, s9, s23\n\t"
        "vfma.f32 s13, s9, s26\n\t"
        "vfma.f32 s12, s10, s24\n\t"
        "vfma.f32 s13, s10, s27\n\t"
        "vfma.f32 s12, s11, s25\n\t"
        "vfma.f32 s13, s11, s28\n\t"
        "vstmia %[acc]!, {s12-s13}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [acc] "+r"(acc), [hb_p] "+r"(hbuf), [n] "+r"(n2)
        : [w] "r"(hw), [hb] "t"(hb)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "cc", "memory");
}

NAM_WS_INL void ws_head4_2f_m7(float *acc, const float *hw, const float *hbuf, unsigned n2) {
    __asm__ volatile(
        "vldmia %[w], {s0-s11}\n\t"
        "1:\n\t"
        "vldmia %[acc], {s12-s13}\n\t"
        "vldmia %[hb], {s14-s28}\n\t"
        "add %[hb], %[hb], #24\n\t"
        "vfma.f32 s12, s0, s14\n\t"
        "vfma.f32 s13, s0, s17\n\t"
        "vfma.f32 s12, s1, s15\n\t"
        "vfma.f32 s13, s1, s18\n\t"
        "vfma.f32 s12, s2, s16\n\t"
        "vfma.f32 s13, s2, s19\n\t"
        "vfma.f32 s12, s3, s17\n\t"
        "vfma.f32 s13, s3, s20\n\t"
        "vfma.f32 s12, s4, s18\n\t"
        "vfma.f32 s13, s4, s21\n\t"
        "vfma.f32 s12, s5, s19\n\t"
        "vfma.f32 s13, s5, s22\n\t"
        "vfma.f32 s12, s6, s20\n\t"
        "vfma.f32 s13, s6, s23\n\t"
        "vfma.f32 s12, s7, s21\n\t"
        "vfma.f32 s13, s7, s24\n\t"
        "vfma.f32 s12, s8, s22\n\t"
        "vfma.f32 s13, s8, s25\n\t"
        "vfma.f32 s12, s9, s23\n\t"
        "vfma.f32 s13, s9, s26\n\t"
        "vfma.f32 s12, s10, s24\n\t"
        "vfma.f32 s13, s10, s27\n\t"
        "vfma.f32 s12, s11, s25\n\t"
        "vfma.f32 s13, s11, s28\n\t"
        "vstmia %[acc]!, {s12-s13}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [acc] "+r"(acc), [hb] "+r"(hbuf), [n] "+r"(n2)
        : [w] "r"(hw)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "cc", "memory");
}

/* Head final pass: multiplies by head_scale hs and writes directly to output[0]. */
NAM_WS_INL void ws_head4_2f_scale_m7(const float *acc, float *out, const float *hw, const float *hbuf, float hs, unsigned n2) {
    __asm__ volatile(
        "vldmia %[w], {s0-s11}\n\t"
        "vmov.f32 s29, %[hs]\n\t"
        "1:\n\t"
        "vldmia %[acc]!, {s12-s13}\n\t"
        "vldmia %[hb], {s14-s28}\n\t"
        "add %[hb], %[hb], #24\n\t"
        "vfma.f32 s12, s0, s14\n\t"
        "vfma.f32 s13, s0, s17\n\t"
        "vfma.f32 s12, s1, s15\n\t"
        "vfma.f32 s13, s1, s18\n\t"
        "vfma.f32 s12, s2, s16\n\t"
        "vfma.f32 s13, s2, s19\n\t"
        "vfma.f32 s12, s3, s17\n\t"
        "vfma.f32 s13, s3, s20\n\t"
        "vfma.f32 s12, s4, s18\n\t"
        "vfma.f32 s13, s4, s21\n\t"
        "vfma.f32 s12, s5, s19\n\t"
        "vfma.f32 s13, s5, s22\n\t"
        "vfma.f32 s12, s6, s20\n\t"
        "vfma.f32 s13, s6, s23\n\t"
        "vfma.f32 s12, s7, s21\n\t"
        "vfma.f32 s13, s7, s24\n\t"
        "vfma.f32 s12, s8, s22\n\t"
        "vfma.f32 s13, s8, s25\n\t"
        "vfma.f32 s12, s9, s23\n\t"
        "vfma.f32 s13, s9, s26\n\t"
        "vfma.f32 s12, s10, s24\n\t"
        "vfma.f32 s13, s10, s27\n\t"
        "vfma.f32 s12, s11, s25\n\t"
        "vfma.f32 s13, s11, s28\n\t"
        "vmul.f32 s12, s12, s29\n\t"
        "vmul.f32 s13, s13, s29\n\t"
        "vstmia %[out]!, {s12-s13}\n\t"
        "subs %[n], %[n], #1\n\t"
        "bne 1b\n\t"
        : [acc] "+r"(acc), [out] "+r"(out), [hb] "+r"(hbuf), [n] "+r"(n2)
        : [w] "r"(hw), [hs] "t"(hs)
        : "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "s12", "s13", "s14", "s15", "s16", "s17", "s18", "s19", "s20", "s21", "s22", "s23", "s24", "s25", "s26", "s27", "s28", "s29", "cc", "memory");
}
#endif

#if defined(__arm__)
__attribute__((section(".itcm")))
#endif
static void ws_layer_scalar(const float *w, int K, const float *const *tap,
                            const float *cond, float *head, const float *li, float *lo,
                            int first_layer, int f_start, int nf) {
    const float *cb = w + K * 9;
    const float *mx = cb + 3;
    const float *lw = mx + 3;
    const float *lb = lw + 9;
    for (int f = f_start; f < nf; f++) {
        float a0 = cb[0] + mx[0] * cond[f];
        float a1 = cb[1] + mx[1] * cond[f];
        float a2 = cb[2] + mx[2] * cond[f];
        for (int k = 0; k < K; k++) {
            const float *wk = w + k * 9;
            const float *xp = tap[k] + f * 3;
            float x0 = xp[0], x1 = xp[1], x2 = xp[2];
            a0 += wk[0] * x0 + wk[3] * x1 + wk[6] * x2;
            a1 += wk[1] * x0 + wk[4] * x1 + wk[7] * x2;
            a2 += wk[2] * x0 + wk[5] * x1 + wk[8] * x2;
        }
        a0 = (a0 >= 0.0f) ? a0 : (a0 * NAM_WS_SLOPE);
        a1 = (a1 >= 0.0f) ? a1 : (a1 * NAM_WS_SLOPE);
        a2 = (a2 >= 0.0f) ? a2 : (a2 * NAM_WS_SLOPE);
        if (first_layer) {
            head[f * 3 + 0] = a0;
            head[f * 3 + 1] = a1;
            head[f * 3 + 2] = a2;
        } else {
            head[f * 3 + 0] += a0;
            head[f * 3 + 1] += a1;
            head[f * 3 + 2] += a2;
        }
        if (lo) {
            const float *lip = li + f * 3;
            float *lop = lo + f * 3;
            lop[0] = lip[0] + lb[0] + lw[0] * a0 + lw[3] * a1 + lw[6] * a2;
            lop[1] = lip[1] + lb[1] + lw[1] * a0 + lw[4] * a1 + lw[7] * a2;
            lop[2] = lip[2] + lb[2] + lw[2] * a0 + lw[5] * a1 + lw[8] * a2;
        }
    }
}

NAM_WS_SETUP_SEC static void ws_bind(nam_a2lite_t *inst) {
    nam_a2lite_state_t *const state = inst->state;
    const nam_a2lite_weights_t *const wt = inst->weights;
    nam_a2lite_layer_t *const d = inst->la0_layers;
    d[0].w  = wt->la0_w + 3;    d[0].rb  = state->la0_l0_rb;  d[0].out  = state->la0_l1_rb;  d[0].cols  = 5 + NAM_A2LITE_MAX_BUFFER_SIZE;    d[0].dil  = 1;   d[0].out_cols  = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[1].w  = wt->la0_w + 75;   d[1].rb  = state->la0_l1_rb;  d[1].out  = state->la0_l2_rb;  d[1].cols  = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[1].dil  = 3;   d[1].out_cols  = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[2].w  = wt->la0_w + 147;  d[2].rb  = state->la0_l2_rb;  d[2].out  = state->la0_l3_rb;  d[2].cols  = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[2].dil  = 7;   d[2].out_cols  = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[3].w  = wt->la0_w + 219;  d[3].rb  = state->la0_l3_rb;  d[3].out  = state->la0_l4_rb;  d[3].cols  = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[3].dil  = 17;  d[3].out_cols  = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[4].w  = wt->la0_w + 291;  d[4].rb  = state->la0_l4_rb;  d[4].out  = state->la0_l5_rb;  d[4].cols  = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[4].dil  = 41;  d[4].out_cols  = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[5].w  = wt->la0_w + 363;  d[5].rb  = state->la0_l5_rb;  d[5].out  = state->la0_l6_rb;  d[5].cols  = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[5].dil  = 101; d[5].out_cols  = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[6].w  = wt->la0_w + 435;  d[6].rb  = state->la0_l6_rb;  d[6].out  = state->la0_l7_rb;  d[6].cols  = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE; d[6].dil  = 239; d[6].out_cols  = 5 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[7].w  = wt->la0_w + 507;  d[7].rb  = state->la0_l7_rb;  d[7].out  = state->la0_l8_rb;  d[7].cols  = 5 + NAM_A2LITE_MAX_BUFFER_SIZE;    d[7].dil  = 1;   d[7].out_cols  = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[8].w  = wt->la0_w + 579;  d[8].rb  = state->la0_l8_rb;  d[8].out  = state->la0_l9_rb;  d[8].cols  = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[8].dil  = 3;   d[8].out_cols  = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[9].w  = wt->la0_w + 651;  d[9].rb  = state->la0_l9_rb;  d[9].out  = state->la0_l10_rb; d[9].cols  = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[9].dil  = 7;   d[9].out_cols  = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[10].w = wt->la0_w + 723;  d[10].rb = state->la0_l10_rb; d[10].out = state->la0_l11_rb; d[10].cols = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[10].dil = 17;  d[10].out_cols = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[11].w = wt->la0_w + 795;  d[11].rb = state->la0_l11_rb; d[11].out = state->la0_l12_rb; d[11].cols = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[11].dil = 41;  d[11].out_cols = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[12].w = wt->la0_w + 867;  d[12].rb = state->la0_l12_rb; d[12].out = state->la0_l13_rb; d[12].cols = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[12].dil = 101; d[12].out_cols = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[13].w = wt->la0_w + 939;  d[13].rb = state->la0_l13_rb; d[13].out = state->la0_l14_rb; d[13].cols = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE; d[13].dil = 239; d[13].out_cols = 14 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[14].w = wt->la0_w + 1011; d[14].rb = state->la0_l14_rb; d[14].out = state->la0_l15_rb; d[14].cols = 14 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[14].dil = 1;   d[14].out_cols = 182 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[15].w = wt->la0_w + 1164; d[15].rb = state->la0_l15_rb; d[15].out = state->la0_l16_rb; d[15].cols = 182 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[15].dil = 13;  d[15].out_cols = 5 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[16].w = wt->la0_w + 1317; d[16].rb = state->la0_l16_rb; d[16].out = state->la0_l17_rb; d[16].cols = 5 + NAM_A2LITE_MAX_BUFFER_SIZE;    d[16].dil = 1;   d[16].out_cols = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[17].w = wt->la0_w + 1389; d[17].rb = state->la0_l17_rb; d[17].out = state->la0_l18_rb; d[17].cols = 15 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[17].dil = 3;   d[17].out_cols = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[18].w = wt->la0_w + 1461; d[18].rb = state->la0_l18_rb; d[18].out = state->la0_l19_rb; d[18].cols = 35 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[18].dil = 7;   d[18].out_cols = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[19].w = wt->la0_w + 1533; d[19].rb = state->la0_l19_rb; d[19].out = state->la0_l20_rb; d[19].cols = 85 + NAM_A2LITE_MAX_BUFFER_SIZE;   d[19].dil = 17;  d[19].out_cols = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[20].w = wt->la0_w + 1605; d[20].rb = state->la0_l20_rb; d[20].out = state->la0_l21_rb; d[20].cols = 205 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[20].dil = 41;  d[20].out_cols = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[21].w = wt->la0_w + 1677; d[21].rb = state->la0_l21_rb; d[21].out = state->la0_l22_rb; d[21].cols = 505 + NAM_A2LITE_MAX_BUFFER_SIZE;  d[21].dil = 101; d[21].out_cols = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE;
    d[22].w = wt->la0_w + 1749; d[22].rb = state->la0_l22_rb; d[22].out = 0;                 d[22].cols = 1195 + NAM_A2LITE_MAX_BUFFER_SIZE; d[22].dil = 239; d[22].out_cols = 0;
    memset(&d[23], 0, sizeof(d[23]));
}

NAM_WS_SETUP_SEC void nam_a2lite_reset(nam_a2lite_t *inst) {
    memset(inst->state, 0, sizeof(*inst->state));
    memset(inst->la0_hbuf, 0, sizeof(inst->la0_hbuf));
    for (int l = 0; l < 23; l++) inst->la0_layers[l].wp = 0;
}

NAM_WS_SETUP_SEC void nam_a2lite_set_weights(nam_a2lite_t *inst, const nam_a2lite_weights_t *weights) {
    inst->weights = weights;
    ws_bind(inst);
}

NAM_WS_SETUP_SEC void nam_a2lite_init(nam_a2lite_t *inst, const nam_a2lite_weights_t *weights, nam_a2lite_state_t *state) {
    inst->weights = weights;
    inst->state = state;
    ws_bind(inst);
    nam_a2lite_reset(inst);
}

#if defined(__arm__)
__attribute__((section(".itcm")))
#endif
void nam_a2lite_process(nam_a2lite_t *inst, const float *const *input, float *const *output, int num_frames) {
    nam_a2lite_state_t *const state = inst->state;
    const nam_a2lite_weights_t *const wt = inst->weights;
    const float *restrict W = wt->la0_w;
    const float *restrict cond = input[0];
    const int nf = num_frames;
#if NAM_WS_M7_ASM
    float z[NAM_A2LITE_MAX_BUFFER_SIZE * 3];
#endif

    /* Rechannel 1 -> 3 directly into layer 0's ring at wp, then fix mirror */
    {
        float *rb0 = state->la0_l0_rb;
        const unsigned cols0 = (unsigned)(5 + NAM_A2LITE_MAX_BUFFER_SIZE);
        const unsigned wp0 = (unsigned)inst->la0_layers[0].wp;
        float *dst = rb0 + wp0 * 3u;
        const float r0 = W[0], r1 = W[1], r2 = W[2];
        for (int f = 0; f < nf; f++) {
            float x = cond[f];
            dst[0] = r0 * x;
            dst[1] = r1 * x;
            dst[2] = r2 * x;
            dst += 3;
        }
        ws_ring_fix(rb0, cols0, wp0, (unsigned)nf);
    }

    float *head = inst->la0_hbuf + 45;
    nam_a2lite_layer_t *layers = inst->la0_layers;
    const unsigned n2 = (unsigned)nf >> 1;

    /* Single fused loop: 1x vpush {d8-d15} per block instead of 23x! */
    for (int l = 0; l < 23; l++) {
        nam_a2lite_layer_t *d = &layers[l];
        nam_a2lite_layer_t *d_next = (l < 22) ? &layers[l + 1] : NULL;
        const int K = (l == 14 || l == 15) ? 15 : 6;
        const float *w = d->w;
        const float *rb = d->rb;
        const int wp = d->wp, cols = d->cols, dil = d->dil;
        const float *tap[15];
        int c = wp - (K - 1) * dil;
        if (c < 0) c += cols;
        for (int k = 0; k < K; k++) {
            tap[k] = rb + c * 3;
            c += dil;
            if (c >= cols) c -= cols;
        }
        const float *li = rb + wp * 3;
        float *lo = d_next ? ((float *)d_next->rb + d_next->wp * 3) : NULL;

#if NAM_WS_M7_ASM
        if (n2 > 0u) {
            const float *cb = w + K * 9;
            const float *lw = cb + 6;
            ws_seed2f_m7(z, cb, cond, n2);
            int k = 0;
            for (; k + 2 <= K; k += 2) {
                ws_pair2f_m7(z, w + k * 9, tap[k], tap[k + 1], n2);
            }
            if (k < K) {
                ws_tap2f_m7(z, w + k * 9, tap[k], n2);
            }
            if (l == 0) {
                ws_post2f_first_m7(z, head, li, lo, lw, n2);
            } else if (lo) {
                ws_post2f_m7(z, head, li, lo, lw, n2);
            } else {
                ws_post2f_last_m7(z, head, n2);
            }
        }
        if (nf & 1) {
            ws_layer_scalar(w, K, tap, cond, head, li, lo, l == 0, nf - 1, nf);
        }
#else
        ws_layer_scalar(w, K, tap, cond, head, li, lo, l == 0, 0, nf);
#endif

        int nwp = wp + nf;
        if (nwp >= cols) nwp -= cols;
        d->wp = nwp;

        if (d_next) {
            ws_ring_fix((float *)d_next->rb, (unsigned)d_next->cols, (unsigned)d_next->wp, (unsigned)nf);
        }
    }

    /* Head 16-tap 3->1 conv with fused bias seed + head_scale write */
    const float *hw = W + 1821;
    const float hb = W[1869];
    const float hs = wt->head_scale;
    float *hout = inst->la0_hout;
    float *out0 = output[0];

#if NAM_WS_M7_ASM
    if (n2 > 0u) {
        ws_head4_2f_seed_m7(hout, hw +  0, inst->la0_hbuf +  0, hb, n2);
        ws_head4_2f_m7(hout, hw + 12, inst->la0_hbuf + 12, n2);
        ws_head4_2f_m7(hout, hw + 24, inst->la0_hbuf + 24, n2);
        ws_head4_2f_scale_m7(hout, out0, hw + 36, inst->la0_hbuf + 36, hs, n2);
    }
    if (nf & 1) {
        int f = nf - 1;
        float acc = hb;
        const float *xp = inst->la0_hbuf + f * 3;
        for (int k = 0; k < 16; k++) {
            acc += hw[k * 3 + 0] * xp[k * 3 + 0]
                 + hw[k * 3 + 1] * xp[k * 3 + 1]
                 + hw[k * 3 + 2] * xp[k * 3 + 2];
        }
        out0[f] = hs * acc;
    }
#else
    for (int f = 0; f < nf; f++) {
        float acc = hb;
        const float *xp = inst->la0_hbuf + f * 3;
        for (int k = 0; k < 16; k++) {
            acc += hw[k * 3 + 0] * xp[k * 3 + 0]
                 + hw[k * 3 + 1] * xp[k * 3 + 1]
                 + hw[k * 3 + 2] * xp[k * 3 + 2];
        }
        out0[f] = hs * acc;
    }
#endif

    /* Shift 15 history columns down in head buffer */
    ws_copy_cols(inst->la0_hbuf, inst->la0_hbuf + nf * 3, 15u);
}

NAM_WS_SETUP_SEC void nam_a2lite_prewarm(nam_a2lite_t *inst) {
    float zero[NAM_A2LITE_MAX_BUFFER_SIZE], out[NAM_A2LITE_MAX_BUFFER_SIZE];
    const float *in_ptrs[1] = { zero };
    float *out_ptrs[1] = { out };
    memset(zero, 0, sizeof(zero));
    for (int done = 0; done < NAM_A2LITE_PREWARM_SAMPLES;) {
        int n = NAM_A2LITE_PREWARM_SAMPLES - done;
        if (n > NAM_A2LITE_MAX_BUFFER_SIZE) n = NAM_A2LITE_MAX_BUFFER_SIZE;
        nam_a2lite_process(inst, in_ptrs, out_ptrs, n);
        done += n;
    }
}

/* Exact closed-form zero-input steady state for the feed-forward causal WaveNet. */
COLD_TEXT void nam_a2lite_silent_begin(nam_a2lite_t *inst, nam_a2lite_silent_t *sol) {
    const nam_a2lite_weights_t *const wt = inst->weights;
    nam_a2lite_layer_t *const layers = inst->la0_layers;
    float c[3] = { 0.0f, 0.0f, 0.0f };
    float h[3] = { 0.0f, 0.0f, 0.0f };

    for (int l = 0; l < 23; l++) {
        layers[l].wp = 0;
        const int K = (l == 14 || l == 15) ? 15 : 6;
        const float *w  = layers[l].w;
        const float *cb = w + K * 9;
        const float *lw = cb + 6;
        const float *lb = lw + 9;
        sol->col[l][0] = c[0];
        sol->col[l][1] = c[1];
        sol->col[l][2] = c[2];

        float a0 = cb[0], a1 = cb[1], a2 = cb[2];
        for (int k = 0; k < K; k++) {
            const float *wk = w + k * 9;
            a0 += wk[0] * c[0] + wk[3] * c[1] + wk[6] * c[2];
            a1 += wk[1] * c[0] + wk[4] * c[1] + wk[7] * c[2];
            a2 += wk[2] * c[0] + wk[5] * c[1] + wk[8] * c[2];
        }
        if (a0 < 0.0f) a0 *= NAM_WS_SLOPE;
        if (a1 < 0.0f) a1 *= NAM_WS_SLOPE;
        if (a2 < 0.0f) a2 *= NAM_WS_SLOPE;
        h[0] += a0;
        h[1] += a1;
        h[2] += a2;

        if (l < 22) {
            float p0 = lb[0] + lw[0] * a0 + lw[3] * a1 + lw[6] * a2;
            float p1 = lb[1] + lw[1] * a0 + lw[4] * a1 + lw[7] * a2;
            float p2 = lb[2] + lw[2] * a0 + lw[5] * a1 + lw[8] * a2;
            c[0] += p0;
            c[1] += p1;
            c[2] += p2;
        }
    }

    sol->head[0] = h[0];
    sol->head[1] = h[1];
    sol->head[2] = h[2];
    const float *hw = wt->la0_w + 1821;
    float acc = wt->la0_w[1869];
    for (int k = 0; k < 16; k++) {
        acc += hw[k * 3 + 0] * h[0] + hw[k * 3 + 1] * h[1] + hw[k * 3 + 2] * h[2];
    }
    sol->dc_out = acc * wt->head_scale;
    sol->layer  = 0u;
    sol->off    = 0u;
}

COLD_TEXT int nam_a2lite_silent_step(nam_a2lite_t *inst, nam_a2lite_silent_t *sol, uint32_t max_cols) {
    uint32_t budget = max_cols ? max_cols : 1u;
    nam_a2lite_layer_t *layers = inst->la0_layers;

    while (sol->layer < 23u && budget > 0u) {
        nam_a2lite_layer_t *d = &layers[sol->layer];
        uint32_t total = (uint32_t)d->cols + (uint32_t)NAM_A2LITE_MAX_BUFFER_SIZE;
        uint32_t rem = (sol->off < total) ? (total - (uint32_t)sol->off) : 0u;
        uint32_t n = (rem > budget) ? budget : rem;
        float *p = (float *)d->rb + (size_t)sol->off * 3u;
        const float v0 = sol->col[sol->layer][0];
        const float v1 = sol->col[sol->layer][1];
        const float v2 = sol->col[sol->layer][2];
        for (uint32_t i = 0u; i < n; i++) {
            p[0] = v0;
            p[1] = v1;
            p[2] = v2;
            p += 3;
        }
        sol->off = (uint16_t)(sol->off + n);
        budget -= n;
        if ((uint32_t)sol->off >= total) {
            d->wp = 0;
            sol->layer++;
            sol->off = 0u;
        }
    }

    if (sol->layer == 23u) {
        const uint32_t hcols = 15u + (uint32_t)NAM_A2LITE_MAX_BUFFER_SIZE;
        float *p = inst->la0_hbuf;
        const float h0 = sol->head[0], h1 = sol->head[1], h2 = sol->head[2];
        for (uint32_t i = 0u; i < hcols; i++) {
            p[0] = h0;
            p[1] = h1;
            p[2] = h2;
            p += 3;
        }
        sol->layer = 24u;
        return 1;
    }
    return (sol->layer >= 24u) ? 1 : 0;
}

NAM_WS_SETUP_SEC static void ws_ld_conv(float *dst, const float **src, int cin, int cout, int taps) {
    const float *w = *src;
    for (int i = 0; i < cout; i++)
        for (int j = 0; j < cin; j++)
            for (int k = 0; k < taps; k++)
                dst[(k * cin + j) * cout + i] = *w++;
    *src = w;
}

NAM_WS_SETUP_SEC int nam_a2lite_load_weights(nam_a2lite_weights_t *dst, const float *weights, int num_weights) {
    static const uint8_t k_ks[23] = {6,6,6,6,6,6,6,6,6,6,6,6,6,6,15,15,6,6,6,6,6,6,6};
    if (num_weights != 1871) return -1;
    const float *w = weights;
    int off = 0;
    ws_ld_conv(dst->la0_w + off, &w, 1, 3, 1); off += 3;
    for (int l = 0; l < 23; l++) {
        int K = k_ks[l];
        ws_ld_conv(dst->la0_w + off, &w, 3, 3, K); off += K * 9;
        memcpy(dst->la0_w + off, w, 3 * sizeof(float)); w += 3; off += 3;
        ws_ld_conv(dst->la0_w + off, &w, 1, 3, 1); off += 3;
        ws_ld_conv(dst->la0_w + off, &w, 3, 3, 1); off += 9;
        memcpy(dst->la0_w + off, w, 3 * sizeof(float)); w += 3; off += 3;
    }
    ws_ld_conv(dst->la0_w + off, &w, 3, 1, 16); off += 48;
    dst->la0_w[off] = *w++;
    dst->head_scale = *w++;
    return 0;
}
