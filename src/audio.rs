//! Plays audio files. A thread of its own talks to the sound device, because
//! opening it and decoding must not stall the window.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};

/// How often the thread reports the position.
const TICK: Duration = Duration::from_millis(200);

/// Whether the file can be played here, judging by its name.
pub fn can_play(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["mp3", "wav", "flac", "ogg", "m4a"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// What is playing.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// `None` while nothing is loaded.
    pub path: Option<PathBuf>,
    pub paused: bool,
    pub position: Duration,
    /// Not every file says how long it is.
    pub duration: Option<Duration>,
    pub error: Option<String>,
}

enum Command {
    Play(PathBuf),
    Pause(bool),
    Seek(Duration),
    Volume(f32),
    Stop,
}

pub struct Audio {
    /// `None` in tests, which must stay silent.
    device: Option<mpsc::Sender<Command>>,
    state: Arc<Mutex<State>>,
}

/// The device and what plays on it. The device closes when this is dropped.
struct Playing {
    player: Player,
    _device: MixerDeviceSink,
}

fn start(path: &Path, volume: f32) -> Result<(Playing, Option<Duration>)> {
    let file = File::open(path).context("Cannot open the file")?;
    let source = Decoder::try_from(file).context("This audio format is not supported")?;
    let duration = source.total_duration();
    let mut device = DeviceSinkBuilder::open_default_sink().context("No sound device")?;
    device.log_on_drop(false);
    let player = Player::connect_new(device.mixer());
    player.set_volume(volume);
    player.append(source);
    Ok((
        Playing {
            player,
            _device: device,
        },
        duration,
    ))
}

fn serve(commands: mpsc::Receiver<Command>, state: Arc<Mutex<State>>) {
    let mut playing: Option<Playing> = None;
    let mut volume = 1.0;
    loop {
        let command = match commands.recv_timeout(TICK) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match command {
            Some(Command::Play(path)) => {
                // The earlier sound stops before the new one is opened.
                playing = None;
                let started = start(&path, volume);
                let mut state = state.lock().unwrap();
                // A later request may already be shown.
                if state.path.as_ref() != Some(&path) {
                    continue;
                }
                match started {
                    Ok((new, duration)) => {
                        state.duration = duration;
                        playing = Some(new);
                    }
                    Err(error) => state.error = Some(format!("{error:#}")),
                }
            }
            Some(Command::Pause(paused)) => {
                if let Some(playing) = &playing {
                    if paused {
                        playing.player.pause();
                    } else {
                        playing.player.play();
                    }
                }
            }
            Some(Command::Seek(position)) => {
                if let Some(playing) = &playing
                    && playing.player.try_seek(position).is_err()
                {
                    state.lock().unwrap().error = Some("Cannot move within this file".into());
                }
            }
            Some(Command::Volume(new)) => {
                volume = new;
                if let Some(playing) = &playing {
                    playing.player.set_volume(volume);
                }
            }
            Some(Command::Stop) => playing = None,
            None => {}
        }
        if let Some(current) = &playing {
            if current.player.empty() {
                // The end of the file.
                playing = None;
                *state.lock().unwrap() = State::default();
            } else {
                state.lock().unwrap().position = current.player.get_pos();
            }
        }
    }
}

impl Audio {
    pub fn system() -> Self {
        let (sender, commands) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || serve(commands, shared));
        Self {
            device: Some(sender),
            state,
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn silent() -> Self {
        Self {
            device: None,
            state: Arc::default(),
        }
    }

    fn send(&self, command: Command) {
        if let Some(device) = &self.device {
            device.send(command).ok();
        }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn play(&self, path: PathBuf) {
        *self.state.lock().unwrap() = State {
            path: Some(path.clone()),
            ..State::default()
        };
        self.send(Command::Play(path));
    }

    pub fn toggle_pause(&self) {
        let paused = {
            let mut state = self.state.lock().unwrap();
            if state.path.is_none() {
                return;
            }
            state.paused = !state.paused;
            state.paused
        };
        self.send(Command::Pause(paused));
    }

    /// Moves forward, or back with `forward` false.
    pub fn skip(&self, step: Duration, forward: bool) {
        let State {
            position, duration, ..
        } = self.state();
        let mut target = if forward {
            position + step
        } else {
            position.saturating_sub(step)
        };
        if let Some(duration) = duration {
            target = target.min(duration);
        }
        self.send(Command::Seek(target));
    }

    /// From 0 (silent) to 100 percent.
    pub fn set_volume(&self, percent: u32) {
        self.send(Command::Volume(percent.min(100) as f32 / 100.));
    }

    pub fn stop(&self) {
        *self.state.lock().unwrap() = State::default();
        self.send(Command::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of silence, 8 kHz mono, 8 bits.
    fn silent_wav() -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        wav.extend(8036u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        for half in [1u16, 1] {
            wav.extend(half.to_le_bytes());
        }
        wav.extend(8000u32.to_le_bytes());
        wav.extend(8000u32.to_le_bytes());
        for half in [1u16, 8] {
            wav.extend(half.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend(8000u32.to_le_bytes());
        wav.extend([128u8; 8000]);
        wav
    }

    #[test]
    fn files_are_recognised_and_a_wav_decodes() {
        assert!(can_play(Path::new("a.MP3")) && can_play(Path::new("b.flac")));
        assert!(!can_play(Path::new("c.txt")) && !can_play(Path::new("mp3")));

        let path = std::env::temp_dir().join(format!("filemanager-{}.wav", std::process::id()));
        std::fs::write(&path, silent_wav()).unwrap();
        let source = Decoder::try_from(File::open(&path).unwrap()).unwrap();
        assert_eq!(source.total_duration(), Some(Duration::from_secs(1)));
        drop(source);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "needs a sound device"]
    fn the_sound_device_plays_a_silent_file() {
        let path =
            std::env::temp_dir().join(format!("filemanager-play-{}.wav", std::process::id()));
        std::fs::write(&path, silent_wav()).unwrap();
        let audio = Audio::system();
        audio.play(path.clone());
        std::thread::sleep(Duration::from_millis(500));
        let state = audio.state();
        assert_eq!(state.error, None);
        assert!(state.position > Duration::ZERO);
        // Playing to the end unloads the file.
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(audio.state().path, None);
        std::fs::remove_file(path).unwrap();
    }
}
