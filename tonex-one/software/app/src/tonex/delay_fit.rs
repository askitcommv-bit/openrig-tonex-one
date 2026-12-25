//! Two delays share the pedal's 435 ms of delay memory (firmware without the SDRAM delay line): what
//! fits, and the question before a second one shortens anything.

use super::*;

impl TonexManager {
    /// The delay that is on in `fx` besides `block`, if any.
    pub(super) fn other_delay_on(fx: &[TonexFxBlock; FX_NUM_BLOCKS], block: usize) -> Option<usize> {
        (0..FX_NUM_BLOCKS).find(|&b| b != block && fx_is_assignable(b) && fx[b].enabled && fx_effective_block(b, fx[b].model) == FX_DELAY)
    }

    pub(super) fn delay_need(fx: &[TonexFxBlock; FX_NUM_BLOCKS], b: usize) -> u32 {
        pod_midi::tonex::delay_need_samples(fx_sub_model(b, fx[b].model), fx[b].p[0])
    }

    /// How far `block`'s delay Time can go while another delay is on: (largest Time p0, the other
    /// delay's block). `None` when no other delay is on (the whole 435 ms is free).
    pub fn delay_time_limit(&self, block: usize) -> Option<(u8, usize)> {
        let other = Self::other_delay_on(&self.fx, block)?;
        let avail = pod_midi::tonex::DELAY_LINE_SAMPLES.saturating_sub(Self::delay_need(&self.fx, other));
        let max = pod_midi::tonex::delay_max_p0(fx_sub_model(block, self.fx[block].model), avail).unwrap_or(0);
        Some((max, other))
    }

    /// With `newcomer` on as in `fx`: the delays to shorten so both fit in the delay memory
    /// (block, set time, new Time), the newcomer first. Empty when they fit.
    fn delay_fit_plan(&self, fx: &[TonexFxBlock; FX_NUM_BLOCKS], newcomer: usize) -> Vec<(usize, f32, u8)> {
        if self.sdram_delay_supported() {
            return Vec::new();
        }
        use pod_midi::tonex::{delay_max_p0, delay_need_samples, delay_time_ms, DELAY_LINE_SAMPLES};
        let Some(other) = Self::other_delay_on(fx, newcomer) else { return Vec::new() };
        if !(fx[newcomer].enabled && fx_effective_block(newcomer, fx[newcomer].model) == FX_DELAY) {
            return Vec::new();
        }
        let (sn, so) = (fx_sub_model(newcomer, fx[newcomer].model), fx_sub_model(other, fx[other].model));
        let (pn, po) = (fx[newcomer].p[0], fx[other].p[0]);
        if delay_need_samples(sn, pn) + delay_need_samples(so, po) <= DELAY_LINE_SAMPLES {
            return Vec::new();
        }
        if let Some(p) = delay_max_p0(sn, DELAY_LINE_SAMPLES.saturating_sub(delay_need_samples(so, po))) {
            return vec![(newcomer, delay_time_ms(sn, pn), p)];
        }
        /* the other one uses (nearly) all of it: newcomer at its shortest, the other gets the rest */
        let po_new = delay_max_p0(so, DELAY_LINE_SAMPLES - delay_need_samples(sn, 0)).unwrap_or(0);
        let mut plan = vec![(other, delay_time_ms(so, po), po_new)];
        if pn != 0 {
            plan.insert(0, (newcomer, delay_time_ms(sn, pn), 0));
        }
        plan
    }

    /// Turning `slot` on as a delay would need more than there is: asks first. False: it fits.
    pub(super) fn prompt_delay_enable(&mut self, slot: usize) -> bool {
        self.prompt_delay(DelayCapPending::Enable(slot))
    }

    /// Asks when `pending` would shorten a delay. False: it fits.
    pub(super) fn prompt_delay(&mut self, pending: DelayCapPending) -> bool {
        let asks = !self.delays_to_shorten(pending).is_empty();
        if asks {
            self.delay_cap_prompt = Some(DelayCapPrompt { pending });
        }
        asks
    }

    /// What `pending` would shorten as the delays are set now (block, set time in ms, new Time p0).
    pub fn delays_to_shorten(&self, pending: DelayCapPending) -> Vec<(usize, f32, u8)> {
        let mut after = self.fx;
        match pending {
            DelayCapPending::Enable(block) => after[block].enabled = true,
            DelayCapPending::Category { block } => after[block] = self.as_new_delay(block),
        }
        let (DelayCapPending::Enable(newcomer) | DelayCapPending::Category { block: newcomer }) = pending;
        self.delay_fit_plan(&after, newcomer)
    }

    /// `block` turned into a delay with its default settings, its Time within what the delay that is
    /// on leaves (no setting of the user's is lost by that).
    pub(super) fn as_new_delay(&self, block: usize) -> TonexFxBlock {
        let (sub, mut p) = default_fx_params_for_category(FX_DELAY);
        if let Some(other) = Self::other_delay_on(&self.fx, block) {
            let avail = pod_midi::tonex::DELAY_LINE_SAMPLES.saturating_sub(Self::delay_need(&self.fx, other));
            if let Some(max) = pod_midi::tonex::delay_max_p0(sub, avail) {
                p[0] = p[0].min(max);
            }
        }
        TonexFxBlock { enabled: self.fx[block].enabled, model: fx_encode_model(block, FX_DELAY, sub), p }
    }

    /// Shorten (`go`), by what is needed now: a time can have been changed on the pedal while the
    /// question was open. Cancel changes nothing.
    pub(super) fn answer_delay_cap(&mut self, go: bool) {
        let Some(DelayCapPrompt { pending }) = self.delay_cap_prompt.take().filter(|_| go) else { return };
        for (block, _, p0) in self.delays_to_shorten(pending) {
            self.apply(TonexIntent::SetFxParam { block, pidx: 0, value: p0 });
        }
        match pending {
            DelayCapPending::Enable(block) => self.set_fx_enable(block, true),
            DelayCapPending::Category { block } => self.set_block_category(block, FX_DELAY, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Delay is on, a second one is asked for: both at their longest.
    fn asked() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m.fw_ver = Some((1, 3, 27)); // before the SDRAM delay line
        for b in [FX_DELAY, FX_EQ] {
            m.fx[b].model = fx_encode_model(b, FX_DELAY, 0);
            m.fx[b].enabled = b == FX_DELAY;
            m.fx[b].p[0] = 127;
        }
        m.apply(TonexIntent::SetFxEnable { block: FX_EQ, enabled: true });
        assert!(m.delay_cap_prompt.is_some() && !m.fx[FX_EQ].enabled);
        m
    }

    #[test]
    fn a_time_set_on_the_pedal_while_it_asks_is_not_overwritten() {
        let mut m = asked();
        let before = m.delays_to_shorten(DelayCapPending::Enable(FX_EQ));
        m.fx[FX_DELAY].p[0] = 0; // the player turned Time down on the pedal
        let now = m.delays_to_shorten(DelayCapPending::Enable(FX_EQ));
        assert_ne!(now, before);
        m.apply(TonexIntent::DelayCapAnswer(true));
        assert!(m.fx[FX_EQ].enabled);
        assert_eq!(m.fx[FX_DELAY].p[0], 0, "what they set stays");
        let shortened = now.iter().find(|p| p.0 == FX_EQ).map_or(127, |p| p.2);
        assert_eq!(m.fx[FX_EQ].p[0], shortened, "and the new one gets all that is left");
    }

    #[test]
    fn nothing_changes_on_cancel() {
        let mut m = asked();
        let before = m.fx;
        m.apply(TonexIntent::DelayCapAnswer(false));
        assert!(m.delay_cap_prompt.is_none() && m.fx == before);
    }
}
