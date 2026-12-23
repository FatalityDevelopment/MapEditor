//! Windows' sound output, which takes sound a block at a time.

#[cfg(windows)]
use std::time::{Duration, Instant};

/// An output that played nothing of what it has for this long is gone.
#[cfg(windows)]
const STUCK: Duration = Duration::from_secs(1);
/// What the output takes at once.
pub const BLOCK_MS: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
}

impl Format {
    /// Samples in this many milliseconds, whole for every channel.
    pub fn samples(self, ms: u32) -> usize {
        (self.rate * ms / 1000) as usize * usize::from(self.channels)
    }
}

/// Where sound goes: Windows' output, or a test's.
pub trait Output {
    /// Whether it takes another block now; an error when it is gone.
    fn has_room(&mut self) -> Result<bool, String>;
    fn write(&mut self, block: &[i16]) -> Result<(), String>;
    /// Drops what it has not played.
    fn silence(&mut self);
}

pub type Opened = Result<Box<dyn Output>, String>;

/// Opens the default output.
pub fn open(format: Format) -> Opened {
    device::open(format)
}

/// `waveOut*`: the oldest of Windows' sound interfaces and the smallest. Its "wave mapper" is the default output,
/// follows when the user picks another, and takes any sample rate (the DS's is 32,728 Hz).
#[cfg(windows)]
mod device {
    use super::*;

    #[repr(C, packed)]
    struct WaveFormat {
        tag: u16,
        channels: u16,
        rate: u32,
        bytes_per_second: u32,
        block_align: u16,
        bits: u16,
        extra: u16,
    }

    #[repr(C)]
    struct WaveHeader {
        data: *mut i16,
        length: u32,
        recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut WaveHeader,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(
            handle: *mut isize,
            device: u32,
            format: *const WaveFormat,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveOutPrepareHeader(handle: isize, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutUnprepareHeader(handle: isize, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutWrite(handle: isize, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutReset(handle: isize) -> u32;
        fn waveOutClose(handle: isize) -> u32;
        fn waveOutGetErrorTextW(error: u32, text: *mut u16, length: u32) -> u32;
    }

    const WAVE_MAPPER: u32 = u32::MAX;
    const PCM: u16 = 1;
    const IN_QUEUE: u32 = 0x10;
    const BAD_DEVICE: u32 = 2;
    const NO_DRIVER: u32 = 6;
    const HEADER: u32 = std::mem::size_of::<WaveHeader>() as u32;
    /// 50 ms with the output.
    const BLOCKS: usize = 5;

    fn describe(error: u32) -> String {
        if matches!(error, BAD_DEVICE | NO_DRIVER) {
            return "Windows has no sound output now.".into();
        }
        let mut text = [0u16; 256];
        // SAFETY: the buffer is as long as said.
        unsafe { waveOutGetErrorTextW(error, text.as_mut_ptr(), text.len() as u32) };
        let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        format!(
            "The sound output failed: {}",
            String::from_utf16_lossy(&text[..end])
        )
    }

    /// A header and its samples, which the output reads until it is done with them; both stay where they are.
    struct Block {
        header: *mut WaveHeader,
        samples: *mut [i16],
    }

    impl Block {
        fn is_queued(&self) -> bool {
            // SAFETY: made by Box::into_raw and freed only in `free`; the output's own thread changes the flags.
            unsafe { (&raw const (*self.header).flags).read_volatile() & IN_QUEUE != 0 }
        }

        /// SAFETY: the output must be done with it.
        unsafe fn free(self) {
            unsafe {
                drop(Box::from_raw(self.header));
                drop(Box::from_raw(self.samples));
            }
        }
    }

    pub struct WaveOut {
        handle: isize,
        blocks: Vec<Block>,
        /// The blocks it had, and since when it has had as many.
        queued: (usize, Instant),
    }

    pub(super) fn open(format: Format) -> Opened {
        let align = format.channels * 2;
        let wave = WaveFormat {
            tag: PCM,
            channels: format.channels,
            rate: format.rate,
            bytes_per_second: format.rate * u32::from(align),
            block_align: align,
            bits: 16,
            extra: 0,
        };
        let mut handle = 0;
        // SAFETY: the format is read during the call only; no callback is asked for.
        let error = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &wave, 0, 0, 0) };
        if error != 0 {
            return Err(describe(error));
        }
        let mut out = WaveOut {
            handle,
            blocks: Vec::new(),
            queued: (0, Instant::now()),
        };
        for _ in 0..BLOCKS {
            let samples = Box::into_raw(vec![0i16; format.samples(BLOCK_MS)].into_boxed_slice());
            let header = Box::into_raw(Box::new(WaveHeader {
                data: samples.cast(),
                length: (samples.len() * 2) as u32,
                recorded: 0,
                user: 0,
                flags: 0,
                loops: 0,
                next: std::ptr::null_mut(),
                reserved: 0,
            }));
            out.blocks.push(Block { header, samples });
            // SAFETY: the header and its samples live until the output is closed (Drop).
            let error = unsafe { waveOutPrepareHeader(handle, header, HEADER) };
            if error != 0 {
                return Err(describe(error));
            }
        }
        Ok(Box::new(out))
    }

    impl Output for WaveOut {
        fn has_room(&mut self) -> Result<bool, String> {
            let queued = self.blocks.iter().filter(|b| b.is_queued()).count();
            if queued != self.queued.0 {
                self.queued = (queued, Instant::now());
            }
            if queued == self.blocks.len() && self.queued.1.elapsed() > STUCK {
                return Err("The sound output stopped.".into());
            }
            Ok(queued < self.blocks.len())
        }

        fn write(&mut self, block: &[i16]) -> Result<(), String> {
            let Some(free) = self.blocks.iter().find(|b| !b.is_queued()) else {
                return Ok(());
            };
            // SAFETY: the output is done with this block, so nothing else reads or writes its samples; a block is
            // as long as those made in `open`, and a shorter one is said to be.
            let error = unsafe {
                let samples = &mut *free.samples;
                let n = block.len().min(samples.len());
                samples[..n].copy_from_slice(&block[..n]);
                (*free.header).length = (n * 2) as u32;
                waveOutWrite(self.handle, free.header, HEADER)
            };
            // Counted from here: it was empty for as long as nothing came.
            self.queued = (self.queued.0 + 1, Instant::now());
            if error == 0 {
                Ok(())
            } else {
                Err(describe(error))
            }
        }

        fn silence(&mut self) {
            // SAFETY: the handle is open until Drop.
            unsafe { waveOutReset(self.handle) };
        }
    }

    impl Drop for WaveOut {
        fn drop(&mut self) {
            // SAFETY: a reset gives every block back; one the output would not let go of (a device pulled out while
            // it read it) is left in memory, never freed under it.
            unsafe {
                waveOutReset(self.handle);
                for block in self.blocks.drain(..) {
                    if waveOutUnprepareHeader(self.handle, block.header, HEADER) == 0
                        && !block.is_queued()
                    {
                        block.free();
                    }
                }
                waveOutClose(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod device {
    use super::*;

    pub(super) fn open(_: Format) -> Opened {
        Err("Sound is played on Windows only.".into())
    }
}
