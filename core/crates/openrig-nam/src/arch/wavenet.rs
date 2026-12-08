//! NAM's "WaveNet": stacked arrays of gated/ungated dilated-convolution layers with residual
//! and skip ("head") paths. Covers the A1 presets (standard / lite / feather / nano), the A2
//! layout (per-layer kernel sizes, LeakyReLU, bottleneck, convolutional head rechannel) and
//! the 0.6/0.7 extensions: gating and blending modes, grouped convolutions, head 1x1 and
//! layer 1x1 options, FiLM conditioning at eight points, a conditioning DSP, and a post-stack
//! head.
//!
//! Weight order (as written by the trainer and read by NeuralAmpModelerCore):
//! for each layer array: rechannel, then for each layer [dilated conv (+bias), input mixin,
//! layer1x1 (+bias, if active), head1x1 (+bias, if active), then the active FiLMs in the order
//! of [`FILM_KEYS`]], then the head rechannel (+bias if `head_bias`); then the post-stack head
//! convolutions (each with bias); finally the head scale.

use serde_json::Value;

use crate::arch::{build, check_child_rate, Dsp};
use crate::error::{invalid, Result};
use crate::json::{
    array_field, bool_field, bool_or, opt, positive_field, positive_or, req, usize_array,
};
use crate::nn::activation::Activation;
use crate::nn::conv::{CausalConv, Conv1x1};
use crate::nn::film::Film;
use crate::weights::WeightReader;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gating {
    None,
    /// `act(top) * secondary(bottom)`.
    Gated,
    /// `alpha * act(top) + (1 - alpha) * top`, with `alpha = secondary(bottom)`.
    Blended,
}

/// FiLM insertion points, in weight order.
const FILM_KEYS: [&str; 8] = [
    "conv_pre_film",
    "conv_post_film",
    "input_mixin_pre_film",
    "input_mixin_post_film",
    "activation_pre_film",
    "activation_post_film",
    "layer1x1_post_film",
    "head1x1_post_film",
];
const CONV_PRE: usize = 0;
const CONV_POST: usize = 1;
const MIXIN_PRE: usize = 2;
const MIXIN_POST: usize = 3;
const ACT_PRE: usize = 4;
const ACT_POST: usize = 5;
const LAYER1X1_POST: usize = 6;
const HEAD1X1_POST: usize = 7;

#[derive(Clone, Copy, Debug, Default)]
struct FilmSpec {
    active: bool,
    shift: bool,
    groups: usize,
}

/// One parsed entry of `config.layers`.
struct ArraySpec {
    input_size: usize,
    condition_size: usize,
    channels: usize,
    bottleneck: usize,
    kernel_sizes: Vec<usize>,
    dilations: Vec<usize>,
    activations: Vec<Activation>,
    gating: Vec<Gating>,
    secondary: Vec<Option<Activation>>,
    groups_input: usize,
    groups_mixin: usize,
    /// `Some(groups)` when the layer 1x1 is active.
    layer1x1: Option<usize>,
    /// `Some((out_channels, groups))` when the head 1x1 is active.
    head1x1: Option<(usize, usize)>,
    films: [FilmSpec; 8],
    head_size: usize,
    head_kernel: usize,
    head_dilation: usize,
    head_bias: bool,
}

impl ArraySpec {
    /// Rows each layer contributes to the skip path.
    fn head_in(&self) -> usize {
        self.head1x1.map_or(self.bottleneck, |(out, _)| out)
    }

    fn parse(cfg: &Value, ctx: &str) -> Result<ArraySpec> {
        let channels = positive_field(cfg, "channels", ctx)?;
        let bottleneck = positive_or(cfg, "bottleneck", channels, ctx)?;
        let dilations = usize_array(cfg, "dilations", ctx)?;
        let n = dilations.len();
        if n == 0 || dilations.contains(&0) {
            return Err(invalid(format!("{ctx}: dilations must be a non-empty list of positive integers")));
        }

        let kernel_sizes = match (opt(cfg, "kernel_size"), opt(cfg, "kernel_sizes")) {
            (Some(_), Some(_)) => {
                return Err(invalid(format!("{ctx}: give only one of kernel_size and kernel_sizes")))
            }
            (Some(_), None) => vec![positive_field(cfg, "kernel_size", ctx)?; n],
            (None, Some(_)) => {
                let k = usize_array(cfg, "kernel_sizes", ctx)?;
                if k.len() != n || k.contains(&0) {
                    return Err(invalid(format!("{ctx}: kernel_sizes needs {n} positive entries")));
                }
                k
            }
            (None, None) => return Err(invalid(format!("{ctx}: missing kernel_size / kernel_sizes"))),
        };

        let activation = req(cfg, "activation", ctx)?;
        let activations = match activation.as_array() {
            Some(list) => {
                if list.len() != n {
                    return Err(invalid(format!("{ctx}: activation list needs {n} entries")));
                }
                list.iter()
                    .map(|a| Activation::from_json(a, ctx))
                    .collect::<Result<Vec<_>>>()?
            }
            None => vec![Activation::from_json(activation, ctx)?; n],
        };

        let (gating, secondary) = parse_gating(cfg, n, ctx)?;

        let layer1x1 = match opt(cfg, "layer1x1") {
            Some(l) => {
                let lctx = format!("{ctx}.layer1x1");
                bool_field(l, "active", &lctx)?.then(|| positive_or(l, "groups", 1, &lctx)).transpose()?
            }
            None => Some(1),
        };
        let head1x1 = match opt(cfg, "head1x1") {
            Some(h) => {
                let hctx = format!("{ctx}.head1x1");
                if bool_field(h, "active", &hctx)? {
                    Some((positive_or(h, "out_channels", channels, &hctx)?, positive_or(h, "groups", 1, &hctx)?))
                } else {
                    None
                }
            }
            None => None,
        };

        let mut films = [FilmSpec::default(); 8];
        for (spec, key) in films.iter_mut().zip(FILM_KEYS) {
            *spec = parse_film(cfg, key, ctx)?;
        }
        if layer1x1.is_none() {
            if bottleneck != channels {
                return Err(invalid(format!(
                    "{ctx}: bottleneck ({bottleneck}) must equal channels ({channels}) when layer1x1 is inactive"
                )));
            }
            if films[LAYER1X1_POST].active {
                return Err(invalid(format!("{ctx}: layer1x1_post_film needs an active layer1x1")));
            }
        }
        if head1x1.is_none() && films[HEAD1X1_POST].active {
            return Err(invalid(format!("{ctx}: head1x1_post_film needs an active head1x1")));
        }

        // Skip-path head: nested "head" object (A2 and newer) or legacy head_size / head_bias.
        let (head_size, head_kernel, head_dilation, head_bias) = match opt(cfg, "head") {
            Some(h) => {
                let hctx = format!("{ctx}.head");
                if !h.is_object() {
                    return Err(invalid(format!("{hctx} must be an object")));
                }
                (
                    positive_field(h, "out_channels", &hctx)?,
                    positive_field(h, "kernel_size", &hctx)?,
                    positive_or(h, "head_dilation", 1, &hctx)?,
                    bool_field(h, "bias", &hctx)?,
                )
            }
            None => (positive_field(cfg, "head_size", ctx)?, 1, 1, bool_field(cfg, "head_bias", ctx)?),
        };

        if let Some(s) = opt(cfg, "slimmable") {
            let method = s.get("method").and_then(Value::as_str).unwrap_or("");
            if !method.is_empty() && method != "slice_channels_uniform" {
                return Err(invalid(format!("{ctx}: unsupported slimmable method '{method}'")));
            }
        }

        Ok(ArraySpec {
            input_size: positive_field(cfg, "input_size", ctx)?,
            condition_size: positive_field(cfg, "condition_size", ctx)?,
            channels,
            bottleneck,
            kernel_sizes,
            dilations,
            activations,
            gating,
            secondary,
            groups_input: positive_or(cfg, "groups_input", 1, ctx)?,
            groups_mixin: positive_or(cfg, "groups_input_mixin", 1, ctx)?,
            layer1x1,
            head1x1,
            films,
            head_size,
            head_kernel,
            head_dilation,
            head_bias,
        })
    }
}

fn parse_gating_name(v: &Value, ctx: &str) -> Result<Gating> {
    match v.as_str() {
        Some("none") => Ok(Gating::None),
        Some("gated") => Ok(Gating::Gated),
        Some("blended") => Ok(Gating::Blended),
        _ => Err(invalid(format!("{ctx}: invalid gating_mode {v}"))),
    }
}

/// Per-layer gating modes and secondary activations (default secondary: Sigmoid).
fn parse_gating(cfg: &Value, n: usize, ctx: &str) -> Result<(Vec<Gating>, Vec<Option<Activation>>)> {
    let modes = match opt(cfg, "gating_mode") {
        Some(Value::Array(list)) => {
            if list.len() != n {
                return Err(invalid(format!("{ctx}: gating_mode list needs {n} entries")));
            }
            list.iter().map(|m| parse_gating_name(m, ctx)).collect::<Result<Vec<_>>>()?
        }
        Some(m) => vec![parse_gating_name(m, ctx)?; n],
        None => {
            let gated = bool_or(cfg, "gated", false, ctx)?;
            vec![if gated { Gating::Gated } else { Gating::None }; n]
        }
    };
    let sec = opt(cfg, "secondary_activation");
    if let Some(Value::Array(list)) = sec {
        if list.len() != n {
            return Err(invalid(format!("{ctx}: secondary_activation list needs {n} entries")));
        }
    }
    let secondary = modes
        .iter()
        .enumerate()
        .map(|(i, &mode)| {
            if mode == Gating::None {
                return Ok(None);
            }
            let spec = match sec {
                Some(Value::Array(list)) => Some(&list[i]).filter(|v| !v.is_null()),
                other => other,
            };
            match spec {
                Some(s) => Activation::from_json(s, ctx).map(Some),
                None => Ok(Some(Activation::Sigmoid)),
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((modes, secondary))
}

fn parse_film(cfg: &Value, key: &str, ctx: &str) -> Result<FilmSpec> {
    let fctx = format!("{ctx}.{key}");
    match opt(cfg, key) {
        None | Some(Value::Bool(false)) => Ok(FilmSpec::default()),
        Some(Value::Bool(true)) => Ok(FilmSpec { active: true, shift: true, groups: 1 }),
        Some(f) if f.is_object() => Ok(FilmSpec {
            active: bool_or(f, "active", true, &fctx)?,
            shift: bool_or(f, "shift", true, &fctx)?,
            groups: positive_or(f, "groups", 1, &fctx)?,
        }),
        Some(other) => Err(invalid(format!("{fctx}: expected an object or a boolean, got {other}"))),
    }
}

/// One residual layer.
struct Layer {
    conv: CausalConv,
    mixin: Conv1x1,
    layer1x1: Option<Conv1x1>,
    head1x1: Option<Conv1x1>,
    films: [Option<Film>; 8],
    act: Activation,
    secondary: Option<Activation>,
    gating: Gating,
    channels: usize,
    bottleneck: usize,
    /// Rows of the pre-activation tensor: 2 * bottleneck when gated/blended.
    z_rows: usize,
    cond_dim: usize,
    head_rows: usize,
    z: Vec<f32>,
    a: Vec<f32>,
    filmed_in: Vec<f32>,
    filmed_cond: Vec<f32>,
    mix: Vec<f32>,
    r: Vec<f32>,
    h: Vec<f32>,
}

impl Layer {
    fn load(spec: &ArraySpec, i: usize, r: &mut WeightReader, ctx: &str) -> Result<Layer> {
        let (ch, b, cond) = (spec.channels, spec.bottleneck, spec.condition_size);
        let gating = spec.gating[i];
        let z_rows = if gating == Gating::None { b } else { 2 * b };
        let head_rows = spec.head_in();
        let act = spec.activations[i].clone();
        act.check_channels(b, ctx)?;
        if let Some(s) = &spec.secondary[i] {
            s.check_channels(b, ctx)?;
        }
        let conv =
            CausalConv::load(ch, z_rows, spec.kernel_sizes[i], spec.dilations[i], true, spec.groups_input, r, ctx)?;
        let mixin = Conv1x1::load(cond, z_rows, false, spec.groups_mixin, r, ctx)?;
        let layer1x1 = spec.layer1x1.map(|g| Conv1x1::load(b, ch, true, g, r, ctx)).transpose()?;
        let head1x1 = spec.head1x1.map(|(out, g)| Conv1x1::load(b, out, true, g, r, ctx)).transpose()?;
        // FiLM target sizes, indexed like FILM_KEYS.
        let dims = [ch, z_rows, cond, z_rows, z_rows, b, ch, head_rows];
        let mut films: [Option<Film>; 8] = Default::default();
        for (k, film) in films.iter_mut().enumerate() {
            let s = spec.films[k];
            if s.active {
                *film = Some(Film::load(cond, dims[k], s.shift, s.groups, r, &format!("{ctx}.{}", FILM_KEYS[k]))?);
            }
        }
        Ok(Layer {
            conv,
            mixin,
            layer1x1,
            head1x1,
            films,
            act,
            secondary: spec.secondary[i].clone(),
            gating,
            channels: ch,
            bottleneck: b,
            z_rows,
            cond_dim: cond,
            head_rows,
            z: Vec::new(),
            a: Vec::new(),
            filmed_in: Vec::new(),
            filmed_cond: Vec::new(),
            mix: Vec::new(),
            r: Vec::new(),
            h: Vec::new(),
        })
    }

    fn receptive_field(&self) -> usize {
        self.conv.lookback()
    }

    fn set_max_block(&mut self, m: usize) {
        self.conv.set_max_block(m);
        for f in self.films.iter_mut().flatten() {
            f.set_max_block(m);
        }
        self.z = vec![0.0; m * self.z_rows];
        let gated = self.gating != Gating::None;
        self.a = vec![0.0; if gated { m * self.bottleneck } else { 0 }];
        let film = |k: usize, rows: usize| vec![0.0; if self.films[k].is_some() { m * rows } else { 0 }];
        self.filmed_in = film(CONV_PRE, self.channels);
        self.filmed_cond = film(MIXIN_PRE, self.cond_dim);
        self.mix = film(MIXIN_POST, self.z_rows);
        self.r = film(LAYER1X1_POST, self.channels);
        self.h = film(HEAD1X1_POST, self.head_rows);
    }

    /// Consumes `x` (channels rows), writes the residual output to `next` and adds this layer's
    /// skip output into `head_acc`.
    fn process(&mut self, x: &[f32], cond: &[f32], next: &mut [f32], head_acc: &mut [f32], n: usize) {
        let (ch, b) = (self.channels, self.bottleneck);

        // Dilated convolution of the (optionally modulated) input.
        if let Some(f) = &mut self.films[CONV_PRE] {
            f.apply(x, cond, &mut self.filmed_in, n);
            self.conv.process(&self.filmed_in, &mut self.z, n);
        } else {
            self.conv.process(x, &mut self.z, n);
        }
        if let Some(f) = &mut self.films[CONV_POST] {
            f.apply_in_place(&mut self.z, cond, n);
        }

        // Input mixin: 1x1 of the conditioning signal, added to the convolution output.
        let cond_src: &[f32] = if let Some(f) = &mut self.films[MIXIN_PRE] {
            f.apply(cond, cond, &mut self.filmed_cond, n);
            &self.filmed_cond
        } else {
            cond
        };
        if let Some(f) = &mut self.films[MIXIN_POST] {
            self.mixin.process(cond_src, &mut self.mix, n);
            f.apply_in_place(&mut self.mix, cond, n);
            add_into(&mut self.z[..n * self.z_rows], &self.mix[..n * self.z_rows]);
        } else {
            self.mixin.accumulate(cond_src, &mut self.z, n);
        }
        if let Some(f) = &mut self.films[ACT_PRE] {
            f.apply_in_place(&mut self.z, cond, n);
        }

        // Activation (plain, gated or blended) -> `a`, `b` rows.
        let a: &mut [f32] = match self.gating {
            Gating::None => {
                self.act.apply(&mut self.z[..n * b], b);
                &mut self.z[..n * b]
            }
            mode => {
                let sec = self.secondary.as_ref().expect("gated layers have a secondary activation");
                let cols = self.z[..n * 2 * b].chunks_exact(2 * b).zip(self.a[..n * b].chunks_exact_mut(b));
                for (zc, ac) in cols {
                    for c in 0..b {
                        let (top, gate) = (zc[c], sec.eval(zc[b + c], c));
                        let act = self.act.eval(top, c);
                        ac[c] = if mode == Gating::Gated { act * gate } else { gate * act + (1.0 - gate) * top };
                    }
                }
                &mut self.a[..n * b]
            }
        };
        if let Some(f) = &mut self.films[ACT_POST] {
            f.apply_in_place(a, cond, n);
        }

        // Residual path.
        match (&self.layer1x1, &mut self.films[LAYER1X1_POST]) {
            (Some(l), None) => l.process_residual(a, x, next, n),
            (Some(l), Some(f)) => {
                l.process(a, &mut self.r, n);
                f.apply_in_place(&mut self.r, cond, n);
                for ((y, x), r) in next[..n * ch].iter_mut().zip(&x[..n * ch]).zip(&self.r[..n * ch]) {
                    *y = x + r;
                }
            }
            (None, _) => next[..n * ch].copy_from_slice(&x[..n * ch]),
        }

        // Skip path.
        match (&self.head1x1, &mut self.films[HEAD1X1_POST]) {
            (Some(h), None) => h.accumulate(a, head_acc, n),
            (Some(h), Some(f)) => {
                h.process(a, &mut self.h, n);
                f.apply_in_place(&mut self.h, cond, n);
                add_into(&mut head_acc[..n * self.head_rows], &self.h[..n * self.head_rows]);
            }
            (None, _) => add_into(&mut head_acc[..n * b], a),
        }
    }
}

#[inline]
fn add_into(acc: &mut [f32], x: &[f32]) {
    acc.iter_mut().zip(x).for_each(|(a, x)| *a += x);
}

/// A rechannel 1x1, a stack of layers, and the head rechannel convolution.
struct LayerArray {
    rechannel: Conv1x1,
    layers: Vec<Layer>,
    head_rechannel: CausalConv,
    channels: usize,
    head_in: usize,
    head_size: usize,
    /// Ping-pong buffers for the residual stream.
    bufs: [Vec<f32>; 2],
    head_acc: Vec<f32>,
    head_out: Vec<f32>,
}

impl LayerArray {
    fn load(spec: &ArraySpec, r: &mut WeightReader, ctx: &str) -> Result<LayerArray> {
        let rechannel = Conv1x1::load(spec.input_size, spec.channels, false, 1, r, ctx)?;
        let layers = (0..spec.dilations.len())
            .map(|i| Layer::load(spec, i, r, &format!("{ctx}.layer[{i}]")))
            .collect::<Result<Vec<_>>>()?;
        let head_rechannel = CausalConv::load(
            spec.head_in(),
            spec.head_size,
            spec.head_kernel,
            spec.head_dilation,
            spec.head_bias,
            1,
            r,
            &format!("{ctx}.head"),
        )?;
        Ok(LayerArray {
            rechannel,
            layers,
            head_rechannel,
            channels: spec.channels,
            head_in: spec.head_in(),
            head_size: spec.head_size,
            bufs: [Vec::new(), Vec::new()],
            head_acc: Vec::new(),
            head_out: Vec::new(),
        })
    }

    fn receptive_field(&self) -> usize {
        self.layers.iter().map(Layer::receptive_field).sum::<usize>() + self.head_rechannel.lookback()
    }

    fn set_max_block(&mut self, m: usize) {
        for l in &mut self.layers {
            l.set_max_block(m);
        }
        self.head_rechannel.set_max_block(m);
        self.bufs = [vec![0.0; m * self.channels], vec![0.0; m * self.channels]];
        self.head_acc = vec![0.0; m * self.head_in];
        self.head_out = vec![0.0; m * self.head_size];
    }

    fn clear(&mut self) {
        for l in &mut self.layers {
            l.conv.clear();
        }
        self.head_rechannel.clear();
    }

    fn process(&mut self, layer_in: &[f32], cond: &[f32], prev_head: Option<&[f32]>, n: usize) {
        self.rechannel.process(layer_in, &mut self.bufs[0], n);
        let acc = &mut self.head_acc[..n * self.head_in];
        match prev_head {
            Some(p) => acc.copy_from_slice(&p[..n * self.head_in]),
            None => acc.fill(0.0),
        }
        for (i, layer) in self.layers.iter_mut().enumerate() {
            let (first, second) = self.bufs.split_at_mut(1);
            let (src, dst) =
                if i % 2 == 0 { (&first[0], &mut second[0]) } else { (&second[0], &mut first[0]) };
            layer.process(src, cond, dst, &mut self.head_acc, n);
        }
        self.head_rechannel.process(&self.head_acc, &mut self.head_out, n);
    }

    /// Residual output of the last layer.
    fn layer_out(&self) -> &[f32] {
        &self.bufs[self.layers.len() % 2]
    }
}

/// Optional post-stack head: `activation -> conv` repeated, on the scaled skip sum.
struct PostHead {
    acts: Vec<Activation>,
    convs: Vec<CausalConv>,
    rows: Vec<usize>,
    bufs: Vec<Vec<f32>>,
}

impl PostHead {
    fn load(cfg: &Value, in_channels: usize, r: &mut WeightReader) -> Result<PostHead> {
        let ctx = "WaveNet.head";
        if let Some(i) = opt(cfg, "in_channels") {
            if crate::json::as_usize(i, ctx)? != in_channels {
                return Err(invalid(format!("{ctx}.in_channels must equal the last layer array's head size")));
            }
        }
        let channels = positive_field(cfg, "channels", ctx)?;
        let out_channels = positive_field(cfg, "out_channels", ctx)?;
        let kernels = usize_array(cfg, "kernel_sizes", ctx)?;
        if kernels.is_empty() || kernels.contains(&0) {
            return Err(invalid(format!("{ctx}.kernel_sizes must be a non-empty list of positive integers")));
        }
        let act = Activation::from_json(req(cfg, "activation", ctx)?, ctx)?;
        let (mut acts, mut convs, mut rows) = (Vec::new(), Vec::new(), Vec::new());
        let mut cin = in_channels;
        for (i, &k) in kernels.iter().enumerate() {
            let cout = if i + 1 == kernels.len() { out_channels } else { channels };
            act.check_channels(cin, ctx)?;
            acts.push(act.clone());
            convs.push(CausalConv::load(cin, cout, k, 1, true, 1, r, ctx)?);
            rows.push(cout);
            cin = cout;
        }
        Ok(PostHead { acts, convs, rows, bufs: Vec::new() })
    }

    fn receptive_field(&self) -> usize {
        1 + self.convs.iter().map(CausalConv::lookback).sum::<usize>()
    }

    fn out_channels(&self) -> usize {
        *self.rows.last().expect("at least one head conv")
    }

    fn set_max_block(&mut self, m: usize) {
        for c in &mut self.convs {
            c.set_max_block(m);
        }
        self.bufs = self.rows.iter().map(|&r| vec![0.0; m * r]).collect();
    }

    fn clear(&mut self) {
        for c in &mut self.convs {
            c.clear();
        }
    }

    /// `input` (in_channels rows) is used as scratch.
    fn process(&mut self, input: &mut [f32], in_rows: usize, output: &mut [f32], n: usize) {
        for i in 0..self.convs.len() {
            let (done, rest) = self.bufs.split_at_mut(i);
            let src: &mut [f32] = if i == 0 { &mut input[..n * in_rows] } else { &mut done[i - 1][..n * self.rows[i - 1]] };
            let rows = if i == 0 { in_rows } else { self.rows[i - 1] };
            self.acts[i].apply(src, rows);
            self.convs[i].process(src, &mut rest[0], n);
        }
        let last = self.bufs.last().expect("at least one head conv");
        let o = self.out_channels();
        output[..n * o].copy_from_slice(&last[..n * o]);
    }
}

pub(crate) struct WaveNet {
    in_channels: usize,
    out_channels: usize,
    condition: Option<Box<dyn Dsp>>,
    cond_dim: usize,
    arrays: Vec<LayerArray>,
    post_head: Option<PostHead>,
    head_scale: f32,
    cond_buf: Vec<f32>,
    scaled: Vec<f32>,
    prewarm: usize,
}

impl WaveNet {
    pub fn build(cfg: &Value, weights: &[f32], sample_rate: Option<f64>, depth: usize) -> Result<WaveNet> {
        let in_channels = positive_or(cfg, "in_channels", 1, "WaveNet")?;
        let condition = match opt(cfg, "condition_dsp") {
            Some(c) => {
                let built = build(c, depth + 1)?;
                check_child_rate(sample_rate, built.sample_rate, "WaveNet.condition_dsp")?;
                if built.dsp.num_inputs() != in_channels {
                    return Err(invalid("WaveNet.condition_dsp input channels must match the WaveNet's"));
                }
                Some(built.dsp)
            }
            None => None,
        };
        let cond_dim = condition.as_ref().map_or(in_channels, |c| c.num_outputs());

        let specs = array_field(cfg, "layers", "WaveNet")?
            .iter()
            .enumerate()
            .map(|(i, a)| ArraySpec::parse(a, &format!("WaveNet.layers[{i}]")))
            .collect::<Result<Vec<_>>>()?;
        if specs.is_empty() {
            return Err(invalid("WaveNet needs at least one layer array"));
        }
        for (i, s) in specs.iter().enumerate() {
            let ctx = format!("WaveNet.layers[{i}]");
            if s.condition_size != cond_dim {
                return Err(invalid(format!(
                    "{ctx}: condition_size {} but the conditioning signal has {cond_dim} channels",
                    s.condition_size
                )));
            }
            let expected_in = if i == 0 { in_channels } else { specs[i - 1].channels };
            if s.input_size != expected_in {
                return Err(invalid(format!("{ctx}: input_size {} but {expected_in} channels arrive", s.input_size)));
            }
            if i > 0 && s.head_in() != specs[i - 1].head_size {
                return Err(invalid(format!(
                    "{ctx}: skip path has {} rows but the previous array's head outputs {}",
                    s.head_in(),
                    specs[i - 1].head_size
                )));
            }
        }

        let mut r = WeightReader::new(weights);
        let arrays = specs
            .iter()
            .enumerate()
            .map(|(i, s)| LayerArray::load(s, &mut r, &format!("WaveNet.layers[{i}]")))
            .collect::<Result<Vec<_>>>()?;
        let last_head = specs.last().expect("non-empty").head_size;
        let post_head = opt(cfg, "head").map(|h| PostHead::load(h, last_head, &mut r)).transpose()?;
        // The trailing weight is the head scale (it supersedes config.head_scale).
        let head_scale = r.next()?;
        r.finish()?;

        let out_channels = post_head.as_ref().map_or(last_head, PostHead::out_channels);
        let prewarm = condition.as_ref().map_or(1, |c| c.prewarm_samples())
            + arrays.iter().map(LayerArray::receptive_field).sum::<usize>()
            + post_head.as_ref().map_or(0, |h| h.receptive_field() - 1);
        Ok(WaveNet {
            in_channels,
            out_channels,
            condition,
            cond_dim,
            arrays,
            post_head,
            head_scale,
            cond_buf: Vec::new(),
            scaled: Vec::new(),
            prewarm,
        })
    }
}

impl Dsp for WaveNet {
    fn num_inputs(&self) -> usize {
        self.in_channels
    }

    fn num_outputs(&self) -> usize {
        self.out_channels
    }

    fn set_max_block(&mut self, m: usize) {
        if let Some(c) = &mut self.condition {
            c.set_max_block(m);
            self.cond_buf = vec![0.0; m * self.cond_dim];
        }
        for a in &mut self.arrays {
            a.set_max_block(m);
        }
        if let Some(h) = &mut self.post_head {
            h.set_max_block(m);
            self.scaled = vec![0.0; m * self.arrays.last().expect("non-empty").head_size];
        }
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        let cond: &[f32] = match &mut self.condition {
            Some(c) => {
                c.process(input, &mut self.cond_buf, n);
                &self.cond_buf
            }
            None => input,
        };
        for i in 0..self.arrays.len() {
            let (done, rest) = self.arrays.split_at_mut(i);
            match done.last() {
                None => rest[0].process(input, cond, None, n),
                Some(prev) => rest[0].process(prev.layer_out(), cond, Some(&prev.head_out), n),
            }
        }
        let last = self.arrays.last().expect("non-empty");
        let rows = last.head_size;
        let skip = &last.head_out[..n * rows];
        let hs = self.head_scale;
        match &mut self.post_head {
            Some(h) => {
                for (s, x) in self.scaled[..n * rows].iter_mut().zip(skip) {
                    *s = hs * x;
                }
                h.process(&mut self.scaled, rows, output, n);
            }
            None => {
                for (y, x) in output[..n * rows].iter_mut().zip(skip) {
                    *y = hs * x;
                }
            }
        }
    }

    fn clear(&mut self) {
        if let Some(c) = &mut self.condition {
            c.clear();
        }
        for a in &mut self.arrays {
            a.clear();
        }
        if let Some(h) = &mut self.post_head {
            h.clear();
        }
    }

    fn prewarm_samples(&self) -> usize {
        self.prewarm
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_and_nested_head_configs_parse() {
        let legacy = json!({"input_size": 1, "condition_size": 1, "head_size": 2, "channels": 3,
            "kernel_size": 3, "dilations": [1, 2], "activation": "Tanh", "gated": false, "head_bias": false});
        let s = ArraySpec::parse(&legacy, "t").unwrap();
        assert_eq!((s.head_size, s.head_kernel, s.head_bias), (2, 1, false));
        assert_eq!(s.kernel_sizes, vec![3, 3]);
        assert_eq!(s.gating, vec![Gating::None; 2]);
        assert_eq!(s.layer1x1, Some(1));

        let a2 = json!({"input_size": 1, "condition_size": 1, "channels": 3, "bottleneck": 3,
            "head": {"out_channels": 1, "kernel_size": 16, "bias": true},
            "kernel_sizes": [6, 15], "dilations": [1, 13],
            "activation": [{"type": "LeakyReLU", "negative_slope": 0.01}, {"type": "LeakyReLU", "negative_slope": 0.01}],
            "gating_mode": ["none", "none"], "secondary_activation": [null, null],
            "head1x1": {"active": false, "out_channels": 1, "groups": 1},
            "layer1x1": {"active": true, "groups": 1},
            "conv_pre_film": {"active": false, "shift": true, "groups": 1}, "slimmable": null});
        let s = ArraySpec::parse(&a2, "t").unwrap();
        assert_eq!((s.head_size, s.head_kernel, s.head_bias), (1, 16, true));
        assert_eq!(s.kernel_sizes, vec![6, 15]);
        assert!(!s.films[CONV_PRE].active);
    }

    #[test]
    fn rejects_inconsistent_configs() {
        let both_kernels = json!({"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 2,
            "kernel_size": 3, "kernel_sizes": [3], "dilations": [1], "activation": "Tanh", "head_bias": false});
        assert!(ArraySpec::parse(&both_kernels, "t").is_err());
        let bad_bottleneck = json!({"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 2,
            "bottleneck": 4, "layer1x1": {"active": false, "groups": 1},
            "kernel_size": 3, "dilations": [1], "activation": "Tanh", "head_bias": false});
        assert!(ArraySpec::parse(&bad_bottleneck, "t").is_err());
    }
}
