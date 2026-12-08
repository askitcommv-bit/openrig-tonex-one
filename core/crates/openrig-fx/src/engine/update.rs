//! Bringing the engine from one version of a preset to the next with the fewest commands, so an
//! edit never restarts anything it doesn't have to.

use super::{EngineHandle, Resolver, Settings};
use crate::chain::Chain;

/// What [`EngineHandle::update`] sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    Nothing,
    /// That many per-block or chain-wide commands (knobs, on/off, sub-model, settings, volume, split).
    Commands(usize),
    /// The chain was recompiled (blocks added, removed, moved, changed family); every block kept
    /// its state by uid.
    Rebuilt,
}

/// Same blocks in the same places, each of the same family (and equally known to this build).
fn same_shape(a: &Chain, b: &Chain, resolve: Resolver) -> bool {
    if a.split.enabled != b.split.enabled {
        return false;
    }
    let (oa, ob) = (a.processing_order(), b.processing_order());
    oa.len() == ob.len()
        && oa.iter().zip(&ob).all(|(x, y)| {
            x.uid == y.uid && (x.lane == y.lane || !a.split.enabled) && resolve(&x.model).map(|r| r.0) == resolve(&y.model).map(|r| r.0)
        })
}

impl EngineHandle {
    /// Sends what turns `before` into `after` (the same preset, edited).
    pub fn update(&self, before: &Chain, after: &Chain, resolve: Resolver) -> Update {
        if !same_shape(before, after, resolve) {
            self.edit_chain(after, resolve);
            return Update::Rebuilt;
        }
        let mut n = 0;
        for b in &after.blocks {
            let Some(a) = before.block(b.uid) else { continue };
            if let (Some((_, sa)), Some((_, sb))) = (resolve(&a.model), resolve(&b.model)) {
                if sa != sb {
                    self.sub_model(b.uid, sb);
                    n += 1;
                }
            }
            for i in 0..4 {
                if a.p[i] != b.p[i] {
                    self.knob(b.uid, i as u8, b.p[i]);
                    n += 1;
                }
            }
            if a.enabled != b.enabled {
                self.enable(b.uid, b.enabled);
                n += 1;
            }
            let (sa, sb) = (Settings::of(a, before.bpm).sanitized(), Settings::of(b, after.bpm).sanitized());
            if sa != sb {
                self.settings(b.uid, sb);
                n += 1;
            }
        }
        if before.volume != after.volume {
            self.volume(after.volume);
            n += 1;
        }
        if before.split != after.split {
            self.split(after.split);
            n += 1;
        }
        if n == 0 { Update::Nothing } else { Update::Commands(n) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Family;
    use crate::chain::{ChainBlock, Lane};
    use crate::engine::ChainEngine;

    fn resolve(id: &str) -> Option<(Family, u8)> {
        let (f, s) = id.split_once('.')?;
        Some((Family::from_key(f)?, s.parse().ok()?))
    }

    fn chain() -> Chain {
        let mut c = Chain::default();
        c.blocks.push(ChainBlock::new(1, "drive.0", [64; 4]));
        c.blocks.push(ChainBlock::new(2, "delay.0", [64; 4]));
        c
    }

    #[test]
    fn cheapest_commands() {
        let (_e, h) = ChainEngine::new();
        let a = chain();
        let mut b = a.clone();
        assert_eq!(h.update(&a, &b, &resolve), Update::Nothing);
        b.blocks[0].p[1] = 3;
        b.blocks[1].enabled = false;
        b.blocks[0].model = "drive.6".into(); // same family: sub-model only
        b.volume = 70;
        assert_eq!(h.update(&a, &b, &resolve), Update::Commands(4));
        let mut c = a.clone();
        c.blocks.swap(0, 1);
        assert_eq!(h.update(&a, &c, &resolve), Update::Rebuilt);
        let mut d = a.clone();
        d.blocks[0].model = "eq.0".into();
        assert_eq!(h.update(&a, &d, &resolve), Update::Rebuilt);
        let mut s = a.clone();
        s.split.enabled = true;
        assert_eq!(h.update(&a, &s, &resolve), Update::Rebuilt);
        let mut l = s.clone();
        l.blocks[1].lane = Lane::B;
        assert_eq!(h.update(&s, &l, &resolve), Update::Rebuilt);
    }
}
