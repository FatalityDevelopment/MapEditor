//! The discs' films (`.PSS`, an MPEG-2 program stream). What one is is read here, and its sound, which is in a layout of
//! the console's own that nothing else reads; the pictures are decoded by ffmpeg, when the user has it.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

use super::sound::Sound;
use crate::{Res, bytes::u32, store};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Movie {
    pub width: usize,
    pub height: usize,
    pub rate: f32,
    pub seconds: f32,
    /// What its sound is, when it has one.
    pub sound: Option<String>,
}

/// One packet of a stream: its kind, and where what it carries begins and ends.
struct Packet {
    kind: u8,
    from: usize,
    to: usize,
}

/// The packets of a part of a film. Payloads can look like the starts of packets, so it goes from one to the next.
struct Packets<'a> {
    d: &'a [u8],
    at: usize,
    /// When the first pack is played.
    clock: Option<f64>,
}

impl Iterator for Packets<'_> {
    type Item = Packet;

    fn next(&mut self) -> Option<Packet> {
        while let [0, 0, 1, kind, rest @ ..] = self.d.get(self.at..)? {
            let at = self.at;
            match *kind {
                0xBA => {
                    self.clock = self.clock.or(clock(rest));
                    self.at += 14 + (*rest.get(9)? as usize & 7);
                }
                0xB9 => return None,
                0xBB.. => {
                    let len = u16::from_be_bytes([*rest.first()?, *rest.get(1)?]) as usize;
                    self.at += 6 + len;
                    return Some(Packet {
                        kind: *kind,
                        from: at + 6,
                        to: self.at,
                    });
                }
                _ => self.at += 1,
            }
        }
        // Out of step.
        self.at += 1;
        self.next_start()
    }
}

impl<'a> Packets<'a> {
    fn of(d: &'a [u8]) -> Self {
        Self {
            d,
            at: 0,
            clock: None,
        }
    }

    fn next_start(&mut self) -> Option<Packet> {
        let rest = self.d.get(self.at..)?;
        self.at += rest.windows(3).position(|w| w == [0, 0, 1])?;
        self.next()
    }
}

/// The time of a pack, in seconds.
fn clock(d: &[u8]) -> Option<f64> {
    let d: [u64; 5] = std::array::from_fn(|i| d.get(i).map_or(0, |b| u64::from(*b)));
    if d[0] & 0xC0 != 0x40 {
        return None;
    }
    let ticks = (d[0] >> 3 & 7) << 30
        | (d[0] & 3) << 28
        | d[1] << 20
        | (d[2] >> 3 & 31) << 15
        | (d[2] & 3) << 13
        | d[3] << 5
        | d[4] >> 3;
    Some(ticks as f64 / 90000.)
}

/// What a packet of the sound's stream carries of the sound.
fn sound_part(d: &[u8]) -> &[u8] {
    let head = 3 + d.get(2).map_or(0, |l| *l as usize);
    let near = d.get(head..).unwrap_or_default();
    let sub = near.iter().take(4).position(|b| (0xA0..0xB0).contains(b));
    sub.and_then(|s| near.get(s + 3..)).unwrap_or_default()
}

/// How a film's sound is stored.
struct Layout {
    kind: u32,
    rate: u32,
    channels: u32,
    /// Bytes of one channel before those of the next.
    block: usize,
}

fn layout(d: &[u8]) -> Option<Layout> {
    let at = |at| u32(d, at).ok();
    (d.starts_with(b"SShd")).then_some(())?;
    Some(Layout {
        kind: at(8)?,
        rate: at(12)?,
        channels: at(16)?,
        block: at(20)? as usize,
    })
}

pub fn read(path: &Path) -> Res<Movie> {
    let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
    let size = store::size(path).map_err(fail)?;
    let head = store::read_part(path, 0, 4 << 20).map_err(fail)?;
    let tail = size.saturating_sub(256 << 10);
    let tail = store::read_part(path, tail, 256 << 10).map_err(fail)?;
    const RATES: [f32; 9] = [0., 23.976, 24., 25., 29.97, 30., 50., 59.94, 60.];
    let mut out = Movie::default();
    let mut all = Packets::of(&head);
    for p in all.by_ref() {
        let body = &head[p.from.min(head.len())..p.to.min(head.len())];
        if (0xE0..0xF0).contains(&p.kind) && out.width == 0 {
            let start = body.windows(8).find(|w| w[..4] == [0, 0, 1, 0xB3]);
            if let Some(s) = start {
                out.width = (s[4] as usize) << 4 | (s[5] >> 4) as usize;
                out.height = (s[5] as usize & 15) << 8 | s[6] as usize;
                out.rate = RATES.get(s[7] as usize & 15).copied().unwrap_or(0.);
            }
        }
        if p.kind == 0xBD && out.sound.is_none() {
            out.sound = layout(sound_part(body)).map(|l| {
                let kind = match l.kind {
                    1 => "16-bit".to_owned(),
                    k => format!("kind {k:#x}"),
                };
                let channels = match l.channels {
                    1 => "mono".to_owned(),
                    2 => "stereo".to_owned(),
                    n => format!("{n} channels"),
                };
                format!("{kind}, {} Hz, {channels}", l.rate)
            });
        }
    }
    let packs = tail.windows(9).rev().find(|w| w[..4] == [0, 0, 1, 0xBA]);
    if let (Some(from), Some(to)) = (all.clock, packs.and_then(|w| clock(&w[4..]))) {
        out.seconds = (to - from).max(0.) as f32;
    }
    if out == Movie::default() {
        return Err("This is not a film.".into());
    }
    Ok(out)
}

/// The film's sound, when it is one that is read: 16 bits a sample, as every film of SOCOM II has it.
pub fn sound(d: &[u8]) -> Option<Sound> {
    let mut all: Vec<u8> = Vec::new();
    for p in Packets::of(d).filter(|p| p.kind == 0xBD) {
        all.extend(sound_part(d.get(p.from..p.to.min(d.len()))?));
    }
    let l = layout(&all)?;
    let body = 8 + u32(&all, 4).ok()? as usize;
    let fits = l.kind == 1
        && (1..=2).contains(&l.channels)
        && (8000..=96000).contains(&l.rate)
        && l.block > 0
        && l.block.is_multiple_of(2);
    if !fits || all.get(body..body + 4)? != b"SSbd" {
        return None;
    }
    let count = l.channels as usize;
    let mut samples = Vec::new();
    for round in all[body + 8..].chunks_exact(l.block * count) {
        for i in (0..l.block).step_by(2) {
            samples.extend(
                (0..count).map(|c| {
                    i16::from_le_bytes([round[c * l.block + i], round[c * l.block + i + 1]])
                }),
            );
        }
    }
    Some(Sound {
        rate: l.rate,
        channels: count as u16,
        samples,
    })
}

// -- its pictures

/// The user's ffmpeg: the one `CODEDESIGNER_FFMPEG` names, one in `PATH`, or the one winget installed, which is not
/// always in it.
pub fn ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let named = std::env::var_os("CODEDESIGNER_FFMPEG").map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let in_path = std::env::split_paths(&path).map(|d| d.join(name));
    let winget = std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join("Microsoft/WinGet"));
    let packages = winget.iter().flat_map(|w| {
        let of = |p: &Path| -> Vec<PathBuf> {
            let list = std::fs::read_dir(p).into_iter().flatten().flatten();
            list.map(|e| e.path()).collect()
        };
        let ours = |p: &PathBuf| p.to_string_lossy().contains("FFmpeg");
        let builds = of(&w.join("Packages")).into_iter().filter(ours);
        let builds: Vec<_> = builds.flat_map(|p| of(&p)).collect();
        builds.into_iter().map(|p| p.join("bin").join(name))
    });
    let linked = winget.iter().map(|w| w.join("Links").join(name));
    let mut all = named
        .into_iter()
        .chain(in_path)
        .chain(linked)
        .chain(packages);
    all.find(|p| p.is_file())
}

/// A film as ffmpeg takes it. One on a disc is a part of the image.
fn source(path: &Path) -> Res<std::ffi::OsString> {
    let Some((image, inside)) = store::split(path).filter(|s| !s.1.is_empty()) else {
        return Ok(path.as_os_str().to_owned());
    };
    let disc = store::disc(&image).map_err(|e| e.to_string())?;
    let e = disc
        .find(&inside)
        .ok_or_else(|| format!("{inside} is not on the disc."))?;
    let from = e.sector as u64 * crate::disc::SECTOR;
    let mut out = std::ffi::OsString::from(format!(
        "subfile,,start,{from},end,{},,:",
        from + e.size as u64
    ));
    out.push(image);
    Ok(out)
}

fn quiet(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without a console window.
        c.creation_flags(0x0800_0000);
    }
    c.args(["-y", "-hide_banner", "-loglevel", "error", "-nostdin"]);
    c
}

/// A film's pictures one after another, decoded as they are asked for.
pub struct Frames {
    child: Child,
    out: ChildStdout,
    pub size: [usize; 2],
}

impl Frames {
    /// From a time in seconds, no larger than `most` wide.
    pub fn open(ffmpeg: &Path, path: &Path, m: &Movie, from: f32, most: usize) -> Res<Self> {
        if m.width == 0 || m.height == 0 {
            return Err("The film does not say how large its pictures are.".into());
        }
        let width = m.width.min(most.max(16)) & !1;
        let size = [width, (m.height * width / m.width).max(2) & !1];
        let mut child = quiet(ffmpeg)
            .args(["-ss", &from.max(0.).to_string(), "-i"])
            .arg(source(path)?)
            .args(["-an", "-sn"])
            .args(["-vf", &format!("scale={}:{}", size[0], size[1])])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg does not start: {e}"))?;
        let out = child.stdout.take().ok_or("ffmpeg has no output.")?;
        Ok(Self { child, out, size })
    }

    /// The next picture, blue first and the top row first; none after the last.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        let mut d = vec![0; self.size[0] * self.size[1] * 4];
        self.out.read_exact(&mut d).ok()?;
        Some(d)
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes a film with its sound as an MP4, which anything plays.
pub fn to_mp4(ffmpeg: &Path, path: &Path, to: &Path) -> Res<()> {
    let d = store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    let wav = to.with_extension("tmp.wav");
    let sound = sound(&d);
    drop(d);
    if let Some(s) = &sound {
        std::fs::write(&wav, s.to_wav()).map_err(|e| format!("{}: {e}", wav.display()))?;
    }
    let mut c = quiet(ffmpeg);
    c.arg("-i").arg(source(path)?);
    // The sound may go on after the last picture.
    match sound.is_some() {
        true => c.arg("-i").arg(&wav).args([
            "-map", "0:v:0", "-map", "1:a:0", "-c:a", "aac", "-b:a", "192k",
        ]),
        false => c.args(["-map", "0:v:0", "-an"]),
    };
    c.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"])
        .args(["-pix_fmt", "yuv420p", "-movflags", "+faststart"])
        .arg(to);
    let done = c.output();
    if sound.is_some() {
        let _ = std::fs::remove_file(&wav);
    }
    let done = done.map_err(|e| format!("ffmpeg does not start: {e}"))?;
    if done.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    let last = said.trim().lines().last().unwrap_or("it does not say why");
    Err(format!("ffmpeg could not convert the film: {last}"))
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    /// The start and the end of a film with a little sound, and no pictures that could be decoded.
    pub fn film() -> Vec<u8> {
        let pack = |ticks: u64| {
            let mut d = vec![0, 0, 1, 0xBA];
            d.push(0x44 | ((ticks >> 30 & 7) << 3) as u8 | (ticks >> 28 & 3) as u8);
            d.push((ticks >> 20) as u8);
            d.push(((ticks >> 15 & 31) << 3) as u8 | 4 | (ticks >> 13 & 3) as u8);
            d.push((ticks >> 5) as u8);
            d.push(((ticks & 31) << 3) as u8 | 4);
            d.extend([0, 0, 0, 0, 0]);
            d
        };
        let packet = |kind: u8, body: &[u8]| {
            let mut d = vec![0, 0, 1, kind];
            d.extend((body.len() as u16).to_be_bytes());
            d.extend(body);
            d
        };
        let mut out = pack(90000);
        out.extend(packet(
            0xE0,
            &[0x80, 0, 0, 0, 0, 1, 0xB3, 0x28, 0x01, 0xC0, 0x14],
        ));
        let mut sound = b"SShd".to_vec();
        for v in [24u32, 1, 48000, 2, 4, 0, 0] {
            sound.extend(v.to_le_bytes());
        }
        sound.extend(b"SSbd");
        sound.extend(16u32.to_le_bytes());
        // Two of the left channel, two of the right, again.
        for v in [1i16, 2, -1, -2, 3, 4, -3, -4] {
            sound.extend(v.to_le_bytes());
        }
        for part in sound.chunks(37) {
            let head = [0x80, 0, 1, 0xFF, 0xA0, 0, 0];
            out.extend(packet(0xBD, &[&head[..], part].concat()));
        }
        out.extend(pack(90000 * 5 / 2));
        out.extend([0, 0, 1, 0xB9]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    #[test]
    fn a_film_and_its_sound_are_read() {
        let dir = Folder::new("film");
        let path = dir.0.join("A.PSS");
        std::fs::write(&path, sample::film()).unwrap();
        let m = read(&path).unwrap();
        assert_eq!((m.width, m.height, m.rate), (640, 448, 29.97));
        assert!((m.seconds - 1.5).abs() < 1e-3);
        assert_eq!(m.sound.as_deref(), Some("16-bit, 48000 Hz, stereo"));
        let s = sound(&sample::film()).unwrap();
        assert_eq!((s.rate, s.channels), (48000, 2));
        assert_eq!(s.samples, [1, -1, 2, -2, 3, -3, 4, -4]);
        assert!(sound(b"nothing").is_none());
        std::fs::write(&path, b"nothing at all in it").unwrap();
        assert!(read(&path).is_err());
    }

    /// Only where there is an ffmpeg.
    #[test]
    fn a_films_pictures_are_decoded_from_a_disc() {
        let Some(tool) = ffmpeg() else { return };
        let dir = Folder::new("frames");
        let made = dir.0.join("made.mpg");
        let done = quiet(&tool)
            .args(["-f", "lavfi", "-i", "color=c=red:s=64x32:r=25:d=1"])
            .args(["-c:v", "mpeg2video", "-f", "vob"])
            .arg(&made)
            .status();
        // Not every build has what is needed to make one.
        if !done.is_ok_and(|d| d.success()) {
            return;
        }
        let iso = dir.0.join("game.iso");
        let image = crate::disc::sample::disc(&[
            ("A.TXT", vec![1]),
            ("B.PSS", std::fs::read(&made).unwrap()),
        ]);
        std::fs::write(&iso, image).unwrap();
        let path = iso.join("B.PSS");
        let m = read(&path).unwrap();
        assert_eq!((m.width, m.height, m.rate), (64, 32, 25.));
        let mut frames = Frames::open(&tool, &path, &m, 0., 32).unwrap();
        assert_eq!(frames.size, [32, 16]);
        let all: Vec<_> = std::iter::from_fn(|| frames.next_frame()).collect();
        assert_eq!(all.len(), 25);
        let [b, g, r, _] = all[0][..4] else {
            panic!("a point")
        };
        assert!(r > 230 && g < 25 && b < 25, "{r} {g} {b}");
        let to = dir.0.join("out.mp4");
        if to_mp4(&tool, &path, &to).is_ok() {
            assert!(std::fs::metadata(&to).unwrap().len() > 500);
        }
    }
}
