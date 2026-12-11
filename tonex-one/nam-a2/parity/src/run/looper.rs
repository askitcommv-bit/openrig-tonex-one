use super::{blocks, Runner};
use crate::Case;
use openrig_fx::dsp::looper::{HoldAction, Looper, LooperCmd, TunerMuteMode};

pub fn runner() -> Option<Runner> {
    Some(run)
}

/// An event code (`c/fam_looper.c`) as the command the PC sends, or the runner's tuner mute.
enum Ev {
    Cmd(LooperCmd),
    Mute(bool),
}

fn event(op: i32, a: i32, b: i32) -> Option<Ev> {
    let (a8, b8) = (a as u8, b as u8);
    Some(Ev::Cmd(match op {
        1..=13 => LooperCmd::from_op(op as u8, a8, b8)?,
        20 => LooperCmd::StompPress,
        21 => LooperCmd::StompHold { ticks: b as u32 },
        22 => LooperCmd::StompRelease { ticks: b as u32 },
        23 => LooperCmd::StompToTuner,
        24 => LooperCmd::SelectNext,
        25 => LooperCmd::Select(a8),
        26 => LooperCmd::ToneKnob { band: a8, pos: b as f32 / 1000.0 },
        27 => LooperCmd::VolumeKnob { pos: b as f32 / 1000.0 },
        30 => LooperCmd::StompDown,
        31 => LooperCmd::StompUp,
        32 => LooperCmd::SetTunerActive(a != 0),
        33 => LooperCmd::SetHoldAction(match b {
            1 => HoldAction::Bypass,
            2 => HoldAction::Off,
            _ => HoldAction::Tuner,
        }),
        35 => return Some(Ev::Mute(a != 0)),
        _ => return None,
    }))
}

/// Drives the looper through its UI handle (the lock-free queue), as the PC app will.
fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let (mut lp, mut h) = Looper::new(c.extra("pool", 480_000) as u32);
    let probe = c.extra("probe", 0);
    let mut evs = Vec::new();
    for n in 0.. {
        let blk = c.extra(&format!("e{n}"), -1);
        if blk < 0 {
            break;
        }
        let code = c.extra(&format!("c{n}"), 0);
        evs.push((blk as usize, code / 1_000_000, (code / 10_000) % 100, code % 10_000));
    }
    let mut muted = false;
    blocks(il, ir, ol, or, |k, l, r, _dry| {
        for &(blk, op, a, b) in &evs {
            if blk != k {
                continue;
            }
            match event(op, a, b) {
                Some(Ev::Cmd(cmd)) => h.send(cmd).expect("queue full"),
                Some(Ev::Mute(m)) => muted = m,
                None => {}
            }
        }
        if muted {
            lp.process_muted(l, r, TunerMuteMode::PauseLoops);
        } else {
            lp.process(l, r);
        }
        while h.poll_event().is_some() {}
        if probe != 0 {
            let pk = h.take_peaks();
            let s = h.snapshot();
            let p = lp.probe();
            r.fill(0.0);
            for i in 0..3 {
                let ls = &s.loops[i];
                if probe == 1 {
                    r[i] = ls.state as u8 as f32;
                    r[3 + i] = ls.length as f32;
                    r[6 + i] = ls.pos as f32;
                    r[9 + i] = pk[i];
                    r[17 + i] = ls.level;
                    r[20 + i] = ls.level_cc as f32;
                    r[23 + i] = ls.in_cc as f32;
                    for b in 0..3 {
                        r[26 + i * 3 + b] = ls.tone_cc[b] as f32;
                        r[35 + i * 3 + b] = p.tone[i][b];
                    }
                    r[44 + i] = p.gain[i];
                } else {
                    r[i] = ls.close_at as f32;
                    r[3 + i] = ls.start as f32;
                    r[6 + i] = p.tail_xfd[i] as f32;
                    r[9 + i] = p.tail_xfd_len[i] as f32;
                    r[12 + i] = ls.was_on as u8 as f32;
                    r[15 + i] = ls.in_cc as f32 * (1.0 / 127.0);
                }
            }
            if probe == 1 {
                r[12] = s.selected as f32;
                r[13] = s.restart as u8 as f32;
                r[14] = s.cycle as f32;
                r[15] = s.used as f32;
                r[16] = s.clear_armed as u8 as f32;
                r[47] = (p.defer as u32 + 4 * p.from as u32 + 16 * p.took_back as u32) as f32;
            } else {
                r[18] = p.last_press as f32;
                r[19] = s.pool_frames as f32;
                r[20] = s.ready as u8 as f32;
            }
        }
    });
}
