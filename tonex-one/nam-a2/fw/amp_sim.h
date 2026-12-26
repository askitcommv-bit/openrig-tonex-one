#ifndef TONEX_AMP_SIM_H
#define TONEX_AMP_SIM_H

#include <stdint.h>
#include "fx.h"

/* Built-in 2x-Oversampled Tube & Solid-State Amp Models for FX_NAM1 / FX_NAM2!
 *   model == 0:     NAM A2-Lite Neural Capture (external .nam/.namb)
 *   model == 1..16: 16 Iconic Real-World Amp Models (~5% CPU each on 600 MHz M7!) */
enum {
    AMP_MODEL_NAM          = 0,  /* NAM A2-Lite Neural Capture */
    AMP_MODEL_TWIN_65      = 1,  /* Fender '65 Twin Reverb (Clean) */
    AMP_MODEL_BASSMAN_59   = 2,  /* Fender '59 Bassman Tweed (Blues Breakup) */
    AMP_MODEL_JC120        = 3,  /* Roland JC-120 Jazz Chorus (Pristine Solid-State) */
    AMP_MODEL_DUMBLE_ODS   = 4,  /* Dumble Overdrive Special (Smooth Fusion Lead) */
    AMP_MODEL_VOX_AC30     = 5,  /* Vox AC30 Top Boost (British Class-A Chime) */
    AMP_MODEL_PLEXI_1959   = 6,  /* Marshall 1959 Super Lead Plexi (Classic Rock) */
    AMP_MODEL_JCM800       = 7,  /* Marshall JCM800 2203 (80s Hard Rock) */
    AMP_MODEL_ROCKERVERB   = 8,  /* Orange Rockerverb 100 (Thick British Crunch) */
    AMP_MODEL_DUAL_RECTO   = 9,  /* Mesa Boogie Dual Rectifier (Modern High-Gain) */
    AMP_MODEL_MARK_V       = 10, /* Mesa Boogie Mark IIC+ / Mark V (Liquid Lead) */
    AMP_MODEL_5150         = 11, /* Peavey 5150 / EVH 5150 III (Tight Metal) */
    AMP_MODEL_SOLDANO_SLO  = 12, /* Soldano SLO-100 (Singing High-Gain) */
    AMP_MODEL_FRIEDMAN_BE  = 13, /* Friedman BE-100 (Hot-Rodded British) */
    AMP_MODEL_DIEZEL_VH4   = 14, /* Diezel VH4 Ch 3 (Percussive Prog Metal) */
    AMP_MODEL_AMPEG_SVT    = 15, /* Ampeg SVT Classic (300W Tube Bass) */
    AMP_MODEL_DARKGLASS_B7 = 16, /* Darkglass B7K Ultra (Modern Metal Bass) */
    AMP_NUM_MODELS         = 17
};

void amp_sim_init(void);
void amp_sim_reset_all(void);
void amp_sim_reset(int unit);

/* Process 48-sample stereo block through built-in Amp Model (unit 0=AMP1, 1=AMP2).
 *   b->model: 1..16 (see enum above)
 *   b->p[0]:  Gain (Preamp Drive 0..127)
 *   b->p[1]:  Master / Power-Amp Sag (0..127, auto-level compensated!)
 *   b->p[2]:  Tone / Presence Voice (0=Warm Dark, 64=Stock, 127=Bright Cut)
 *   b->p[3]:  Block Level (-12..+12 dB, 64=0 dB; note: NAM uses p[1]=Level, p[2]=Mix) */
void amp_sim_process(int unit, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);

#endif /* TONEX_AMP_SIM_H */
