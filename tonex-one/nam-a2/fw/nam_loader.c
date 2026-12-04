/* Compact NAM A2-Lite weight loader.
 *
 * The engine's generated nam_a2lite_load_weights() (vendor file, "do not edit") is 118 unrolled
 * copy steps compiled at -O3: 21 KB of the 136 KB firmware slot for code that runs once per
 * capture load. Here the same steps are data: build_and_boot.py reads them out of that very
 * function into nam_loader_table.h at every build (and stops the build if its shape changes),
 * so this loader follows engine updates and always writes exactly what the vendor loader would. */

#include "nam_loader.h"
#include <stdint.h>

typedef struct {
    uint16_t off;  /* first float in dst->la0_w */
    uint8_t  cin;  /* 0 = plain copy of `taps` floats */
    uint8_t  cout;
    uint8_t  taps;
} nam_loader_op_t;

#include "nam_loader_table.h" /* generated: NAM_LOADER_NUM_WEIGHTS, k_nam_loader_ops[] */

int nam_loader_load(nam_a2lite_weights_t *dst, const float *weights, int num_weights) {
    if (num_weights != NAM_LOADER_NUM_WEIGHTS) return -1;
    const float *w = weights;
    for (uint32_t e = 0; e < sizeof(k_nam_loader_ops) / sizeof(k_nam_loader_ops[0]); e++) {
        const nam_loader_op_t *op = &k_nam_loader_ops[e];
        float *d = dst->la0_w + op->off;
        if (op->cin == 0u) { /* nam_ld_copy */
            for (uint32_t n = 0; n < op->taps; n++) d[n] = *w++;
            continue;
        }
        /* nam_ld_conv: for out i, for in j, for tap k -> dst[(k * cin + j) * cout + i] */
        for (uint32_t i = 0; i < op->cout; i++)
            for (uint32_t j = 0; j < op->cin; j++)
                for (uint32_t k = 0; k < op->taps; k++)
                    d[(k * op->cin + j) * op->cout + i] = *w++;
    }
    dst->head_scale = *w++;
    return 0;
}
