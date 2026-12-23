//! Plays one sound: a thread hands it to the output a block at a time, and says where it is.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use map_editor::media::sound::Sound;

use crate::base::sound_output::{BLOCK_MS, Format, Opened, Output};

/// What the output has and has not played yet when it takes no more, in blocks.
const AHEAD: usize = 5;

#[derive(Default)]
struct Shared {
    /// The samples that were handed over.
    at: AtomicUsize,
    stop: AtomicBool,
    over: AtomicBool,
    problem: Mutex<Option<String>>,
}

/// A sound that is played until its end, or until this is dropped.
pub struct Voice {
    shared: Arc<Shared>,
    /// The samples in a second, of all channels, and in a block.
    second: f32,
    block: usize,
    from: usize,
}

impl Voice {
    /// Plays a sound from a time in seconds.
    pub fn play(
        sound: Arc<Sound>,
        from: f32,
        open: impl FnOnce(Format) -> Opened + Send + 'static,
    ) -> Self {
        let format = Format {
            rate: sound.rate,
            channels: sound.channels,
        };
        let channels = usize::from(sound.channels);
        let from = (from.max(0.) * sound.rate as f32) as usize * channels;
        let from = from.min(sound.samples.len());
        let shared = Arc::new(Shared::default());
        shared.at.store(from, Ordering::SeqCst);
        let ours = shared.clone();
        // The output is made, used and closed on this thread.
        let thread = std::thread::Builder::new().name("asset-sound".into());
        let run = move || {
            let said = open(format).and_then(|o| run(&ours, &sound, format, o));
            if let Err(e) = said {
                *ours.problem.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
            }
            ours.over.store(true, Ordering::SeqCst);
        };
        if let Err(e) = thread.spawn(run) {
            *shared
                .problem
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(e.to_string());
            shared.over.store(true, Ordering::SeqCst);
        }
        Self {
            shared,
            second: (format.rate * u32::from(format.channels)) as f32,
            block: format.samples(BLOCK_MS),
            from,
        }
    }

    pub fn is_over(&self) -> bool {
        self.shared.over.load(Ordering::SeqCst)
    }

    /// What is heard now, in seconds from the sound's start.
    pub fn time(&self) -> f32 {
        let at = self.shared.at.load(Ordering::SeqCst);
        let waiting = if self.is_over() {
            0
        } else {
            self.block * AHEAD
        };
        at.saturating_sub(waiting).max(self.from) as f32 / self.second
    }

    /// Why it is not heard.
    pub fn problem(&self) -> Option<String> {
        let problem = self.shared.problem.lock();
        problem.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

fn run(
    shared: &Shared,
    sound: &Sound,
    format: Format,
    mut output: Box<dyn Output>,
) -> Result<(), String> {
    let block = format.samples(BLOCK_MS).max(1);
    // Silence at the end, so that what is before it is heard before the output is closed.
    let mut after = 0;
    let quiet = vec![0; block];
    while !shared.stop.load(Ordering::SeqCst) && after <= AHEAD {
        if !output.has_room()? {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        }
        let at = shared.at.load(Ordering::SeqCst);
        let end = (at + block).min(sound.samples.len());
        if at < end {
            output.write(&sound.samples[at..end])?;
            shared.at.store(end, Ordering::SeqCst);
        } else {
            output.write(&quiet)?;
            after += 1;
        }
    }
    output.silence();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Arc<Mutex<Vec<i16>>>);

    impl Output for Fake {
        fn has_room(&mut self) -> Result<bool, String> {
            Ok(true)
        }

        fn write(&mut self, block: &[i16]) -> Result<(), String> {
            self.0.lock().unwrap().extend(block);
            Ok(())
        }

        fn silence(&mut self) {}
    }

    #[test]
    fn a_sound_is_played_to_its_end() {
        let sound = Arc::new(Sound {
            rate: 8000,
            channels: 1,
            samples: (1..=1000).collect(),
        });
        let heard = Arc::new(Mutex::new(Vec::new()));
        let out = heard.clone();
        let v = Voice::play(sound.clone(), 0.1, |f| {
            assert_eq!((f.rate, f.channels), (8000, 1));
            Ok(Box::new(Fake(out)))
        });
        let start = std::time::Instant::now();
        while !v.is_over() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!((v.time(), v.problem()), (0.125, None));
        let heard = heard.lock().unwrap();
        assert_eq!(heard[..200], (801..=1000).collect::<Vec<i16>>());
        assert!(heard[200..].iter().all(|s| *s == 0));
        let v = Voice::play(sound, 0., |_| Err("none".into()));
        while !v.is_over() {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(v.problem().as_deref(), Some("none"));
    }
}
