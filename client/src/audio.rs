//! Voice: mic -> Opus -> server, server -> Opus decode -> mixer -> speakers.
//! Everything mono 48 kHz internally; tiny linear resampler to device rates.
use crate::net::{Cmd, CmdTx};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
#[allow(unused_imports)]
use cpal::Sample as _;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

const RATE: u32 = 48_000;
const FRAME: usize = 960; // 20 ms

pub struct Shared {
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    pub active: AtomicBool,
    pub transmit: AtomicBool, // send to server (in a voice channel)
    pub loopback: AtomicBool, // mic test: hear yourself
    pub muted_users: Mutex<std::collections::HashSet<i64>>, // people you don't want to hear
    pub mic_level: AtomicU32, // f32 bits
    pub vad: AtomicU32,       // f32 bits
    pub volume: AtomicU32,    // f32 bits
    out_rate: AtomicU32,
    session: AtomicU64,
    mixer: Mutex<HashMap<i64, UserBuf>>,
}

fn getf(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}
fn setf(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed)
}

impl Shared {
    pub fn mic_level(&self) -> f32 {
        getf(&self.mic_level)
    }
    pub fn set_vad(&self, v: f32) {
        setf(&self.vad, v)
    }
    pub fn set_volume(&self, v: f32) {
        setf(&self.volume, v)
    }
}

#[derive(Default)]
struct UserBuf {
    q: VecDeque<f32>,
    primed: bool,
}

enum ACmd {
    Start { input: Option<String>, output: Option<String> },
    Stop,
}

pub struct Audio {
    tx: mpsc::Sender<ACmd>,
    pub shared: Arc<Shared>,
}

/// Linear resampler, keeps state between chunks.
struct Lin {
    step: f64,
    pos: f64,
    last: f32,
}
impl Lin {
    fn new(from: u32, to: u32) -> Self {
        Lin { step: from as f64 / to as f64, pos: 0.0, last: 0.0 }
    }
    fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len() as f64;
        while self.pos < n {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.last } else { input[i - 1] };
            let b = input[i];
            out.push(a + (b - a) * f);
            self.pos += self.step;
        }
        self.pos -= n;
        self.last = input[input.len() - 1];
    }
}

pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let ins = host
        .input_devices()
        .map(|d| d.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let outs = host
        .output_devices()
        .map(|d| d.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    (ins, outs)
}

impl Audio {
    pub fn new(net: CmdTx, vin_rx: mpsc::Receiver<(i64, Vec<u8>)>) -> Self {
        let shared = Arc::new(Shared {
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            active: AtomicBool::new(false),
            transmit: AtomicBool::new(false),
            loopback: AtomicBool::new(false),
            muted_users: Mutex::new(Default::default()),
            mic_level: AtomicU32::new(0),
            vad: AtomicU32::new(0.015f32.to_bits()),
            volume: AtomicU32::new(1.0f32.to_bits()),
            out_rate: AtomicU32::new(RATE),
            session: AtomicU64::new(0),
            mixer: Mutex::new(HashMap::new()),
        });

        let sh = shared.clone();
        std::thread::Builder::new()
            .name("voice-dec".into())
            .stack_size(256 * 1024)
            .spawn(move || decoder_thread(sh, vin_rx))
            .unwrap();

        let (tx, rx) = mpsc::channel::<ACmd>();
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("audio".into())
            .stack_size(512 * 1024)
            .spawn(move || control_thread(sh, rx, net))
            .unwrap();
        Audio { tx, shared }
    }

    pub fn start(&self, input: Option<String>, output: Option<String>) {
        let _ = self.tx.send(ACmd::Start { input, output });
    }
    pub fn stop(&self) {
        let _ = self.tx.send(ACmd::Stop);
    }
}

fn decoder_thread(sh: Arc<Shared>, rx: mpsc::Receiver<(i64, Vec<u8>)>) {
    let mut decs: HashMap<i64, (opus::Decoder, Lin)> = HashMap::new();
    let mut session = 0;
    let mut pcm = vec![0f32; FRAME * 6];
    let mut res = Vec::with_capacity(FRAME * 2);
    while let Ok((uid, pkt)) = rx.recv() {
        if !sh.active.load(Ordering::Relaxed) || sh.muted_users.lock().map(|m| m.contains(&uid)).unwrap_or(false) {
            continue;
        }
        let s = sh.session.load(Ordering::Relaxed);
        let out_rate = sh.out_rate.load(Ordering::Relaxed);
        if s != session {
            decs.clear();
            session = s;
        }
        let entry = match decs.entry(uid) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match opus::Decoder::new(RATE, opus::Channels::Mono) {
                Ok(d) => v.insert((d, Lin::new(RATE, out_rate))),
                Err(_) => continue,
            },
        };
        let n = match entry.0.decode_float(&pkt, &mut pcm, false) {
            Ok(n) => n,
            Err(_) => continue,
        };
        res.clear();
        entry.1.run(&pcm[..n], &mut res);
        let max = (out_rate as usize) / 4; // max 250 ms queued per user
        if let Ok(mut m) = sh.mixer.lock() {
            let b = m.entry(uid).or_default();
            b.q.extend(res.iter().copied());
            if b.q.len() > max {
                let drop = b.q.len() - max / 2;
                b.q.drain(..drop);
            }
        }
    }
}

fn find_device(host: &cpal::Host, name: &Option<String>, input: bool) -> Option<cpal::Device> {
    if let Some(n) = name {
        let found = if input { host.input_devices().ok() } else { host.output_devices().ok() }
            .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(n.as_str())));
        if found.is_some() {
            return found;
        }
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

fn control_thread(sh: Arc<Shared>, rx: mpsc::Receiver<ACmd>, net: CmdTx) {
    let mut streams: Vec<cpal::Stream> = Vec::new();
    while let Ok(cmd) = rx.recv() {
        streams.clear(); // stopping drops streams -> encoder thread ends
        sh.active.store(false, Ordering::Relaxed);
        if let Ok(mut m) = sh.mixer.lock() {
            m.clear();
        }
        let ACmd::Start { input, output } = cmd else { continue };
        sh.session.fetch_add(1, Ordering::Relaxed);
        let host = cpal::default_host();

        if let Some(dev) = find_device(&host, &output, false) {
            if let Ok(cfg) = dev.default_output_config() {
                sh.out_rate.store(cfg.sample_rate().0, Ordering::Relaxed);
                let ch = cfg.channels() as usize;
                let sc: cpal::StreamConfig = cfg.clone().into();
                let s = match cfg.sample_format() {
                    cpal::SampleFormat::F32 => out_stream::<f32>(&dev, &sc, ch, sh.clone()),
                    cpal::SampleFormat::I16 => out_stream::<i16>(&dev, &sc, ch, sh.clone()),
                    cpal::SampleFormat::U16 => out_stream::<u16>(&dev, &sc, ch, sh.clone()),
                    _ => None,
                };
                if let Some(s) = s {
                    let _ = s.play();
                    streams.push(s);
                }
            }
        }

        if let Some(dev) = find_device(&host, &input, true) {
            if let Ok(cfg) = dev.default_input_config() {
                let rate = cfg.sample_rate().0;
                let ch = cfg.channels() as usize;
                let sc: cpal::StreamConfig = cfg.clone().into();
                let (ptx, prx) = mpsc::sync_channel::<Vec<f32>>(64);
                let s = match cfg.sample_format() {
                    cpal::SampleFormat::F32 => in_stream::<f32>(&dev, &sc, ch, ptx),
                    cpal::SampleFormat::I16 => in_stream::<i16>(&dev, &sc, ch, ptx),
                    cpal::SampleFormat::U16 => in_stream::<u16>(&dev, &sc, ch, ptx),
                    _ => None,
                };
                if let Some(s) = s {
                    let _ = s.play();
                    streams.push(s);
                    let sh2 = sh.clone();
                    let net2 = net.clone();
                    std::thread::Builder::new()
                        .name("voice-enc".into())
                        .stack_size(256 * 1024)
                        .spawn(move || encoder_thread(sh2, prx, rate, net2))
                        .unwrap();
                }
            }
        }
        sh.active.store(true, Ordering::Relaxed);
    }
}

fn out_stream<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    ch: usize,
    sh: Arc<Shared>,
) -> Option<cpal::Stream> {
    dev.build_output_stream(
        cfg,
        move |data: &mut [T], _| {
            let vol = getf(&sh.volume);
            let deaf = sh.deafened.load(Ordering::Relaxed);
            let prime = sh.out_rate.load(Ordering::Relaxed) as usize / 16; // ~60 ms jitter buffer
            let mut guard = sh.mixer.try_lock().ok();
            for frame in data.chunks_mut(ch) {
                let mut s = 0.0f32;
                if let Some(m) = guard.as_mut() {
                    for b in m.values_mut() {
                        if !b.primed && b.q.len() >= prime {
                            b.primed = true;
                        }
                        if b.primed {
                            match b.q.pop_front() {
                                Some(x) => s += x,
                                None => b.primed = false,
                            }
                        }
                    }
                }
                let v = if deaf { 0.0 } else { (s * vol).clamp(-1.0, 1.0) };
                for o in frame.iter_mut() {
                    *o = T::from_sample(v);
                }
            }
        },
        |e| eprintln!("output error: {e}"),
        None,
    )
    .ok()
}

fn in_stream<T: SizedSample>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    ch: usize,
    tx: mpsc::SyncSender<Vec<f32>>,
) -> Option<cpal::Stream>
where
    f32: FromSample<T>,
{
    dev.build_input_stream(
        cfg,
        move |data: &[T], _| {
            let mono: Vec<f32> = data
                .chunks(ch)
                .map(|f| f.iter().map(|x| x.to_sample::<f32>()).sum::<f32>() / ch as f32)
                .collect();
            let _ = tx.try_send(mono);
        },
        |e| eprintln!("input error: {e}"),
        None,
    )
    .ok()
}

fn encoder_thread(sh: Arc<Shared>, rx: mpsc::Receiver<Vec<f32>>, in_rate: u32, net: CmdTx) {
    let Ok(mut enc) = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip) else { return };
    let _ = enc.set_bitrate(opus::Bitrate::Bits(32_000));
    let _ = enc.set_inband_fec(true);
    let mut rs = Lin::new(in_rate, RATE);
    let mut buf: Vec<f32> = Vec::with_capacity(FRAME * 4);
    let mut tmp = Vec::with_capacity(FRAME * 2);
    let mut out = vec![0u8; 1275];
    let mut hang = 0u32;
    let mut speaking = false;
    // mic test: decode our own packets and play them back
    let mut self_dec = opus::Decoder::new(RATE, opus::Channels::Mono).ok();
    let mut self_rs = Lin::new(RATE, sh.out_rate.load(Ordering::Relaxed));
    let mut self_pcm = vec![0f32; FRAME * 6];
    let mut self_out = Vec::with_capacity(FRAME * 2);
    while let Ok(chunk) = rx.recv() {
        tmp.clear();
        rs.run(&chunk, &mut tmp);
        buf.extend_from_slice(&tmp);
        while buf.len() >= FRAME {
            let frame: Vec<f32> = buf.drain(..FRAME).collect();
            let rms = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
            setf(&sh.mic_level, rms);
            let blocked = sh.muted.load(Ordering::Relaxed) || sh.deafened.load(Ordering::Relaxed);
            if !blocked && rms >= getf(&sh.vad) {
                hang = 15; // keep sending 300 ms after voice stops
            } else if hang > 0 {
                hang -= 1;
            }
            let now = hang > 0 && !blocked;
            let transmit = sh.transmit.load(Ordering::Relaxed);
            let loopback = sh.loopback.load(Ordering::Relaxed);
            if now != speaking {
                speaking = now;
                if transmit {
                    let _ = net.send(Cmd::Speaking(now));
                }
            }
            if now && (transmit || loopback) {
                if let Ok(n) = enc.encode_float(&frame, &mut out) {
                    if transmit {
                        let _ = net.send(Cmd::VoiceOut(out[..n].to_vec()));
                    }
                    if loopback {
                        if let Some(d) = self_dec.as_mut() {
                            if let Ok(m) = d.decode_float(&out[..n], &mut self_pcm, false) {
                                self_out.clear();
                                self_rs.run(&self_pcm[..m], &mut self_out);
                                if let Ok(mut mx) = sh.mixer.lock() {
                                    let b = mx.entry(0).or_default();
                                    b.q.extend(self_out.iter().copied());
                                    let max = sh.out_rate.load(Ordering::Relaxed) as usize / 4;
                                    if b.q.len() > max {
                                        let drop = b.q.len() - max / 2;
                                        b.q.drain(..drop);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if speaking && sh.transmit.load(Ordering::Relaxed) {
        let _ = net.send(Cmd::Speaking(false));
    }
    setf(&sh.mic_level, 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resample_and_opus_roundtrip() {
        // 44.1k mic -> 48k
        let input: Vec<f32> = (0..44100).map(|i| (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / 44100.0).sin() * 0.5).collect();
        let mut rs = Lin::new(44100, 48000);
        let mut out = Vec::new();
        for c in input.chunks(441) { rs.run(c, &mut out); }
        assert!((out.len() as i64 - 48000).abs() < 3, "len {}", out.len());
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        enc.set_bitrate(opus::Bitrate::Bits(32_000)).unwrap();
        let mut dec = opus::Decoder::new(RATE, opus::Channels::Mono).unwrap();
        let (mut e_in, mut e_out, mut bytes) = (0f32, 0f32, 0usize);
        let mut pkt = vec![0u8; 1275]; let mut pcm = vec![0f32; FRAME];
        for f in out.chunks_exact(FRAME).skip(5) {
            let n = enc.encode_float(f, &mut pkt).unwrap(); bytes += n;
            let m = dec.decode_float(&pkt[..n], &mut pcm, false).unwrap();
            e_in += f.iter().map(|x| x*x).sum::<f32>(); e_out += pcm[..m].iter().map(|x| x*x).sum::<f32>();
        }
        println!("energy ratio {:.2}, avg packet {} bytes", e_out / e_in, bytes / 44);
        assert!((e_out / e_in) > 0.7 && (e_out / e_in) < 1.3);
    }
}
