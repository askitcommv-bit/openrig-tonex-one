//! Hands-on check of the audio backend on this machine (written for the Linux ALSA backend,
//! runs on every backend).
//!
//! ```text
//! cargo run --release -p openrig-audio --example audio_check -- list
//! cargo run --release -p openrig-audio --example audio_check -- tone [OUT] [--secs 3]
//! cargo run --release -p openrig-audio --example audio_check -- loop IN OUT [--secs 5]
//! cargo run --release -p openrig-audio --example audio_check -- roundtrip [OUT] [--in IN] [--secs 6]
//! ```
//!
//! Common flags: `--mode ll|direct|standard` (default ll) and `--buffer auto|32|64|128|256|512`.
//! Endpoints are ids from `list` (`default`, `pulse`, `hw:CARD=One,DEV=0`, ...).
//!
//! `roundtrip` plays a train of noise bursts on OUT and records them back, from `--in IN` (e.g. a
//! loop cable) or by default from the sound server's monitor of OUT, and finds each burst by
//! cross-correlation. It reports the app-to-app latency: from handing a burst to the render
//! stream until reading it back from the capture stream.

use openrig_audio::backend::{CaptureStream, RenderStream, WaitOutcome};
use openrig_audio::{
    list_endpoints, AudioRouteHandle, BufferPreference, ChannelMix, EndpointSelector, Flow, LatencyMode,
    PushRender, PushRenderConfig, RouteConfig, RoutePolicy,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct Opts {
    positional: Vec<String>,
    input: Option<String>,
    secs: f32,
    mode: LatencyMode,
    buffer: BufferPreference,
}

fn parse_args() -> anyhow::Result<Opts> {
    let mut o = Opts {
        positional: Vec::new(),
        input: None,
        secs: 0.0,
        mode: LatencyMode::SharedLowLatency,
        buffer: BufferPreference::AutoLowest,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| anyhow::anyhow!("{a} needs a value"));
        match a.as_str() {
            "--secs" => o.secs = value()?.parse()?,
            "--in" => o.input = Some(value()?),
            "--mode" => {
                o.mode = match value()?.as_str() {
                    "ll" => LatencyMode::SharedLowLatency,
                    "direct" | "exclusive" => LatencyMode::Exclusive,
                    "standard" => LatencyMode::SharedStandard,
                    m => anyhow::bail!("unknown mode {m}"),
                }
            }
            "--buffer" => {
                o.buffer = match value()?.as_str() {
                    "auto" => BufferPreference::AutoLowest,
                    "32" => BufferPreference::Samples32,
                    "64" => BufferPreference::Samples64,
                    "128" => BufferPreference::Samples128,
                    "256" => BufferPreference::Samples256,
                    "512" => BufferPreference::Samples512,
                    b => anyhow::bail!("unknown buffer {b}"),
                }
            }
            _ => o.positional.push(a),
        }
    }
    Ok(o)
}

fn main() -> anyhow::Result<()> {
    let o = parse_args()?;
    let cmd = o.positional.first().map(String::as_str).unwrap_or("list");
    match cmd {
        "list" => list(),
        "tone" => tone(&o),
        "loop" => route_loop(&o),
        "roundtrip" => roundtrip(&o),
        other => anyhow::bail!("unknown command {other} (list, tone, loop, roundtrip)"),
    }
}

fn default_id(flow: Flow) -> anyhow::Result<String> {
    list_endpoints(flow)?
        .into_iter()
        .find(|e| e.is_default)
        .map(|e| e.id)
        .ok_or_else(|| anyhow::anyhow!("no default endpoint"))
}

fn list() -> anyhow::Result<()> {
    for (flow, title) in [(Flow::Playback, "Outputs"), (Flow::Recording, "Inputs")] {
        let t = Instant::now();
        let eps = list_endpoints(flow)?;
        println!("{title} ({:.1} ms):", t.elapsed().as_secs_f64() * 1000.0);
        for e in eps {
            println!("  {:<28} {}{}", e.id, e.name, if e.is_default { "  [default]" } else { "" });
        }
    }
    println!("Modes: {}", LatencyMode::available().iter().map(|m| m.label()).collect::<Vec<_>>().join(" | "));
    Ok(())
}

fn tone(o: &Opts) -> anyhow::Result<()> {
    let out = match o.positional.get(1) {
        Some(id) => id.clone(),
        None => default_id(Flow::Playback)?,
    };
    let secs = if o.secs > 0.0 { o.secs } else { 3.0 };
    let mut player = PushRender::open(&PushRenderConfig {
        output_id: out.clone(),
        source_rate: 48_000,
        latency_mode: o.mode,
        buffer: o.buffer,
    })?;
    player.set_gain_db(-12.0);
    println!("tone 440 Hz on {out} for {secs} s");
    let mut phase = 0.0f32;
    let mut block = vec![[0.0f32; 2]; 48];
    let start = Instant::now();
    let mut next = start;
    let mut report = start + Duration::from_secs(1);
    while start.elapsed().as_secs_f32() < secs {
        for f in block.iter_mut() {
            let v = (phase * std::f32::consts::TAU).sin() * 0.5;
            *f = [v, v];
            phase = (phase + 440.0 / 48_000.0).fract();
        }
        player.push(&block);
        next += Duration::from_millis(1);
        while Instant::now() < next {
            thread::sleep(Duration::from_micros(200));
        }
        if Instant::now() >= report {
            report += Duration::from_secs(1);
            print_telemetry(&player.telemetry());
        }
        anyhow::ensure!(!player.is_lost(), "output lost");
    }
    print_telemetry(&player.telemetry());
    Ok(())
}

fn print_telemetry(t: &openrig_audio::RouteTelemetry) {
    println!(
        "  {:?}/{:?} · {}→{} Hz · periods {}/{} · est. {:.1} ms · drift {:+.0} ppm · xruns {} · peak {:.3}{}",
        t.capture_mode,
        t.render_mode,
        t.capture_rate,
        t.render_rate,
        t.capture_period_frames,
        t.render_period_frames,
        t.estimated_latency_ms,
        t.drift_ppm,
        t.xruns,
        t.peak,
        t.status_note.as_deref().map(|n| format!("\n  note: {n}")).unwrap_or_default()
    );
}

fn route_loop(o: &Opts) -> anyhow::Result<()> {
    let (Some(input), Some(output)) = (o.positional.get(1), o.positional.get(2)) else {
        anyhow::bail!("loop IN OUT");
    };
    let secs = if o.secs > 0.0 { o.secs } else { 5.0 };
    let route = AudioRouteHandle::start(
        RouteConfig {
            enabled: true,
            source: Some(EndpointSelector::ById(input.clone())),
            destination: Some(EndpointSelector::ById(output.clone())),
            mode: o.mode,
            buffer: o.buffer,
            allow_fallback: true,
            mix: ChannelMix::Stereo,
            gain_db: -6.0,
        },
        RoutePolicy { label: "check".into(), capture_mode_override: None },
    );
    println!("loop {input} -> {output} for {secs} s");
    let start = Instant::now();
    while start.elapsed().as_secs_f32() < secs {
        thread::sleep(Duration::from_secs(1));
        println!("  {}", route.telemetry().summary_line());
    }
    let t = Instant::now();
    drop(route);
    println!("stopped in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}

/// Deterministic white noise burst (LCG), amplitude 0.5.
fn burst(len: usize) -> Vec<f32> {
    let mut x = 0x1234_5678u32;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        })
        .collect()
}

fn roundtrip(o: &Opts) -> anyhow::Result<()> {
    let out = match o.positional.get(1) {
        Some(id) => id.clone(),
        None => default_id(Flow::Playback)?,
    };
    let secs = if o.secs > 0.0 { o.secs } else { 6.0 };
    let t_open = Instant::now();
    let mut ren = RenderStream::open(&out, o.mode, o.buffer, true)?;
    let ren_open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    let mut cap = match &o.input {
        Some(id) => CaptureStream::open(id, o.mode, o.buffer, true)?,
        None => CaptureStream::open_loopback(&out)?,
    };
    println!("opened render in {ren_open_ms:.1} ms, capture in {:.1} ms", t_open.elapsed().as_secs_f64() * 1000.0 - ren_open_ms);
    let (ri, ci) = (ren.info().clone(), cap.info().clone());
    println!("render  {out}: {:?} {} Hz, {} ch {:?}, period {} buffer {} queue {}", ri.actual_mode, ri.format.sample_rate, ri.format.channels, ri.format.sample_format, ri.period_frames, ri.buffer_frames, ri.queue_frames);
    println!("capture {}: {:?} {} Hz, {} ch {:?}, period {} buffer {}", o.input.as_deref().unwrap_or("(monitor of render)"), ci.actual_mode, ci.format.sample_rate, ci.format.channels, ci.format.sample_format, ci.period_frames, ci.buffer_frames);
    #[cfg(all(target_os = "linux", feature = "alsa"))]
    println!("ALSA PCMs: render {} · capture {}", ren.pcm_name(), cap.pcm_name());
    for note in [&ri.fallback_reason, &ci.fallback_reason].into_iter().flatten() {
        println!("note: {note}");
    }
    anyhow::ensure!(ri.format.sample_rate == ci.format.sample_rate, "render and capture rates differ");
    let rate = ri.format.sample_rate as usize;
    let template = burst(1024);
    let every = rate / 2; // one burst per 0.5 s

    let stop = Arc::new(AtomicBool::new(false));
    let writes: Arc<Mutex<Vec<Instant>>> = Arc::default();
    // Captured left channel, and (arrival time, frames captured so far) per read.
    type Captured = (Vec<f32>, Vec<(Instant, usize)>);
    let reads: Arc<Mutex<Captured>> = Arc::default();
    cap.start()?;
    ren.start()?;

    let (c_stop, c_reads) = (stop.clone(), reads.clone());
    let capture = thread::spawn(move || -> anyhow::Result<u64> {
        let _rt = cap.realtime_guard();
        let mut buf = Vec::with_capacity(4096);
        while !c_stop.load(Ordering::Acquire) {
            match cap.wait(100) {
                WaitOutcome::Ready => {
                    let n = cap.read_into(&mut buf).map_err(|_| anyhow::anyhow!("capture lost"))?;
                    if n > 0 {
                        let now = Instant::now();
                        let mut r = c_reads.lock().unwrap();
                        r.0.extend(buf.iter().map(|f| f[0]));
                        let total = r.0.len();
                        r.1.push((now, total));
                    }
                }
                WaitOutcome::Timeout => {}
                WaitOutcome::Failed => anyhow::bail!("capture failed"),
            }
        }
        #[cfg(all(target_os = "linux", feature = "alsa"))]
        return Ok(cap.xruns());
        #[cfg(not(all(target_os = "linux", feature = "alsa")))]
        Ok(0)
    });
    let (r_stop, r_writes, r_template) = (stop.clone(), writes.clone(), template.clone());
    let render = thread::spawn(move || -> anyhow::Result<u64> {
        let _rt = ren.realtime_guard();
        let mut scratch = Vec::new();
        let mut pos = 0usize;
        while !r_stop.load(Ordering::Acquire) {
            match ren.wait(100) {
                WaitOutcome::Ready => {
                    ren.render_block(ChannelMix::Stereo, 1.0, &mut scratch, |out| {
                        for f in out.iter_mut() {
                            let k = pos % every;
                            if k == 0 {
                                r_writes.lock().unwrap().push(Instant::now());
                            }
                            let v = r_template.get(k).copied().unwrap_or(0.0);
                            *f = [v, v];
                            pos += 1;
                        }
                    })
                    .map_err(|_| anyhow::anyhow!("render lost"))?;
                }
                WaitOutcome::Timeout => {}
                WaitOutcome::Failed => anyhow::bail!("render failed"),
            }
        }
        #[cfg(all(target_os = "linux", feature = "alsa"))]
        return Ok(ren.xruns());
        #[cfg(not(all(target_os = "linux", feature = "alsa")))]
        Ok(0)
    });
    thread::sleep(Duration::from_secs_f32(secs));
    stop.store(true, Ordering::Release);
    let ren_xruns = render.join().map_err(|_| anyhow::anyhow!("render thread panicked"))??;
    let cap_xruns = capture.join().map_err(|_| anyhow::anyhow!("capture thread panicked"))??;

    let writes = writes.lock().unwrap().clone();
    let (signal, read_log) = std::mem::take(&mut *reads.lock().unwrap());
    let arrival = |idx: usize| read_log.iter().find(|(_, total)| *total > idx).map(|(t, _)| *t);
    let index_at = |t: Instant| read_log.iter().take_while(|(rt, _)| *rt <= t).last().map_or(0, |(_, total)| *total);
    let energy: f32 = template.iter().map(|v| v * v).sum();
    let mut lat = Vec::new();
    let last_read = read_log.last().map(|(t, _)| *t);
    for (b, &t_write) in writes.iter().enumerate().skip(1) {
        // Only bursts with a full search window recorded after them.
        if last_read.is_none_or(|t| t < t_write + Duration::from_millis(450)) {
            break;
        }
        // The burst can only arrive after it was handed over, and before the next one.
        let from = index_at(t_write);
        let to = (from + every - template.len()).min(signal.len().saturating_sub(template.len()));
        let mut best = (0.0f32, 0usize);
        for lag in from..to {
            let c: f32 = template.iter().zip(&signal[lag..]).map(|(a, s)| a * s).sum();
            if c > best.0 {
                best = (c, lag);
            }
        }
        let window = &signal[best.1..best.1 + template.len().min(signal.len() - best.1)];
        let sig_energy: f32 = window.iter().map(|v| v * v).sum();
        let score = best.0 / (energy * sig_energy).sqrt().max(1e-9);
        if score < 0.5 {
            println!("  burst {b}: not found (best correlation {score:.2})");
            continue;
        }
        if let Some(t_read) = arrival(best.1) {
            lat.push(t_read.duration_since(t_write).as_secs_f64() * 1000.0);
        }
    }
    anyhow::ensure!(!lat.is_empty(), "no burst came back ({} frames captured)", signal.len());
    let mut sorted = lat.clone();
    sorted.sort_by(f64::total_cmp);
    println!(
        "round trip app→{}→app over {} bursts: min {:.1} ms · median {:.1} ms · max {:.1} ms · xruns render {} capture {}",
        out,
        sorted.len(),
        sorted[0],
        sorted[sorted.len() / 2],
        sorted[sorted.len() - 1],
        ren_xruns,
        cap_xruns
    );
    #[cfg(all(target_os = "linux", feature = "alsa"))]
    println!("real-time priority: {:?}", openrig_audio::realtime_status());
    Ok(())
}
