//! Ringtone, outgoing-call beeps and the message "ding" — synthesized, no sound files.
//! Opens its own tiny output stream only while something plays, then closes it.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::f32::consts::TAU;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum Ring {
    Off,
    Incoming,
    Outgoing,
}

enum Cmd {
    Ring(Ring),
    Ding,
}

#[derive(Default)]
struct Synth {
    rate: f32,
    ring: Option<(Ring, f32)>, // kind, time
    dings: Vec<f32>,           // start times of active dings
    t: f32,
}

impl Synth {
    fn sample(&mut self) -> f32 {
        let dt = 1.0 / self.rate;
        let mut s = 0.0;
        if let Some((kind, t)) = self.ring.as_mut() {
            s += match kind {
                // incoming: bright 3-note arpeggio, twice, then a pause (2.4 s loop)
                Ring::Incoming => {
                    let p = *t % 2.4;
                    let notes = [659.25, 783.99, 987.77, 659.25, 783.99, 987.77];
                    let idx = (p / 0.16) as usize;
                    if idx < notes.len() {
                        let local = p - idx as f32 * 0.16;
                        let env = (local / 0.01).min(1.0) * (-local * 9.0).exp();
                        let f = notes[idx];
                        env * ((TAU * f * *t).sin() * 0.6 + (TAU * f * 2.0 * *t).sin() * 0.15)
                    } else {
                        0.0
                    }
                }
                // outgoing: soft "tuu… tuu…" (1 s on, 2 s off)
                Ring::Outgoing => {
                    let p = *t % 3.0;
                    if p < 1.0 {
                        let env = (p / 0.03).min(1.0) * ((1.0 - p) / 0.05).min(1.0);
                        env * 0.35 * ((TAU * 425.0 * *t).sin())
                    } else {
                        0.0
                    }
                }
                Ring::Off => 0.0,
            };
            *t += dt;
        }
        // ding: two quick bell tones
        self.dings.retain(|st| self.t - st < 0.6);
        for st in &self.dings {
            let l = self.t - st;
            let tone = |f: f32, at: f32| {
                let x = l - at;
                if x < 0.0 {
                    0.0
                } else {
                    (-x * 12.0).exp() * (TAU * f * x).sin()
                }
            };
            s += 0.4 * (tone(880.0, 0.0) + tone(1318.5, 0.09));
        }
        self.t += dt;
        s.clamp(-1.0, 1.0) * 0.6
    }
    fn active(&self) -> bool {
        self.ring.is_some() || !self.dings.is_empty()
    }
}

pub struct Sound {
    tx: mpsc::Sender<Cmd>,
}

impl Sound {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("sound".into())
            .stack_size(256 * 1024)
            .spawn(move || run(rx))
            .unwrap();
        Sound { tx }
    }
    pub fn ring(&self, r: Ring) {
        let _ = self.tx.send(Cmd::Ring(r));
    }
    pub fn ding(&self) {
        let _ = self.tx.send(Cmd::Ding);
    }
}

fn run(rx: mpsc::Receiver<Cmd>) {
    let synth = Arc::new(Mutex::new(Synth { rate: 48000.0, ..Default::default() }));
    let mut stream: Option<cpal::Stream> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(cmd) => {
                {
                    let mut s = synth.lock().unwrap();
                    match cmd {
                        Cmd::Ring(Ring::Off) => s.ring = None,
                        Cmd::Ring(r) => {
                            if s.ring.map(|x| x.0) != Some(r) {
                                s.ring = Some((r, 0.0));
                            }
                        }
                        Cmd::Ding => {
                            let t = s.t;
                            s.dings.push(t);
                        }
                    }
                }
                if stream.is_none() && synth.lock().unwrap().active() {
                    stream = open(synth.clone());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        if stream.is_some() && !synth.lock().unwrap().active() {
            stream = None; // release the audio device when silent
        }
    }
}

fn open(synth: Arc<Mutex<Synth>>) -> Option<cpal::Stream> {
    let dev = cpal::default_host().default_output_device()?;
    let cfg = dev.default_output_config().ok()?;
    let ch = cfg.channels() as usize;
    synth.lock().unwrap().rate = cfg.sample_rate().0 as f32;
    let sc: cpal::StreamConfig = cfg.clone().into();
    macro_rules! build {
        ($t:ty) => {
            dev.build_output_stream(
                &sc,
                move |data: &mut [$t], _| {
                    let mut s = synth.lock().unwrap();
                    for frame in data.chunks_mut(ch) {
                        let v = s.sample();
                        for o in frame.iter_mut() {
                            *o = <$t as cpal::FromSample<f32>>::from_sample_(v);
                        }
                    }
                },
                |e| eprintln!("sound error: {e}"),
                None,
            )
        };
    }
    let st = match cfg.sample_format() {
        cpal::SampleFormat::F32 => build!(f32),
        cpal::SampleFormat::I16 => build!(i16),
        cpal::SampleFormat::U16 => build!(u16),
        _ => return None,
    }
    .ok()?;
    st.play().ok()?;
    Some(st)
}
