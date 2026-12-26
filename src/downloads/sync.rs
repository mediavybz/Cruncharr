//! Finds out how much later or earlier a dub starts, by comparing the pictures of both videos.
//! Dubs often have another intro of the publisher, or none.

use std::path::Path;

use super::tools::{self, text};

const WIDTH: usize = 256;
const HEIGHT: usize = 144;
const PIXELS: usize = WIDTH * HEIGHT;
const START_LASTS: f64 = 120.0;
const END_LASTS: f64 = 360.0;
/// How alike two pictures have to be, where 1 means equal.
const LIKENESS: f64 = 0.9;
/// How far apart the brightness of two pictures may be on average, where 1 is black and white.
const DIFFERENCE: f64 = 0.04;

/// The first picture of a scene.
struct Scene {
    at: f64,
    pixels: Vec<u8>,
    mean: f64,
    variance: f64,
}

/// The seconds by which the sound of `other` has to be moved to fit `base`.
pub async fn offset(base: &Path, other: &Path, accelerator: Option<&str>) -> Result<f64, String> {
    let (base_length, other_length) = tokio::try_join!(length(base), length(other))?;
    let window = |path, from, lasts| scenes(path, from, lasts, accelerator);
    let (base_start, other_start) = tokio::try_join!(
        window(base, 0.0, START_LASTS),
        window(other, 0.0, START_LASTS)
    )?;
    let end_of = |length: f64| (length - END_LASTS).max(0.0);
    let (mut base_end, mut other_end) = tokio::try_join!(
        window(base, end_of(base_length), END_LASTS),
        window(other, end_of(other_length), END_LASTS)
    )?;
    let offsets = tokio::task::spawn_blocking(move || {
        base_end.reverse();
        other_end.reverse();
        let start = first_match(&base_start, &other_start);
        start.zip(first_match(&base_end, &other_end))
    });
    let offsets = offsets.await.map_err(|error| error.to_string())?;
    let (start, end) = offsets.ok_or("The videos have too few pictures in common.")?;
    tracing::info!("The dub is {start:.2} s off at the start and {end:.2} s at the end");
    match (start - end).abs() {
        difference if difference < 0.1 => Ok(start),
        difference if difference > 1.0 => Err(format!(
            "The dub is cut differently: {start:.2} s off at the start, {end:.2} s at the end."
        )),
        _ => Ok(end),
    }
}

async fn length(path: &Path) -> Result<f64, String> {
    match tools::probe(path).await?.seconds {
        seconds if seconds > 0.0 => Ok(seconds),
        _ => Err("The length of a video is not known.".into()),
    }
}

fn first_match(base: &[Scene], other: &[Scene]) -> Option<f64> {
    base.iter().find_map(|scene| {
        let same = other.iter().find(|candidate| scene.is_like(candidate))?;
        Some(scene.at - same.at)
    })
}

impl Scene {
    fn new(at: f64, pixels: Vec<u8>) -> Self {
        let sum: u64 = pixels.iter().map(|pixel| u64::from(*pixel)).sum();
        let mean = sum as f64 / PIXELS as f64;
        let squares = pixels
            .iter()
            .map(|pixel| (f64::from(*pixel) - mean).powi(2));
        let variance = squares.sum::<f64>() / PIXELS as f64;
        Self {
            at,
            pixels,
            mean,
            variance,
        }
    }

    /// A picture in one colour looks like any other in that colour.
    fn is_plain(&self) -> bool {
        const LEAST_CONTRAST: f64 = 0.05 * 255.0;
        self.variance.sqrt() < LEAST_CONTRAST
    }

    fn is_like(&self, other: &Scene) -> bool {
        if self.is_plain() || other.is_plain() {
            return false;
        }
        let pairs = || self.pixels.iter().zip(&other.pixels);
        let difference: u64 = pairs().map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        if difference as f64 / PIXELS as f64 >= DIFFERENCE * 255.0 {
            return false;
        }
        let products =
            pairs().map(|(a, b)| (f64::from(*a) - self.mean) * (f64::from(*b) - other.mean));
        let covariance = products.sum::<f64>() / PIXELS as f64;
        // Structural similarity, with its usual constants for 8 bits.
        let (c1, c2) = ((0.01_f64 * 255.0).powi(2), (0.03_f64 * 255.0).powi(2));
        let brightness =
            (2.0 * self.mean * other.mean + c1) / (self.mean.powi(2) + other.mean.powi(2) + c1);
        let structure = (2.0 * covariance + c2) / (self.variance + other.variance + c2);
        brightness * structure > LIKENESS
    }
}

/// Reads the pictures where the scene changes, small and grey.
async fn scenes(
    path: &Path,
    from: f64,
    lasts: f64,
    accelerator: Option<&str>,
) -> Result<Vec<Scene>, String> {
    let output = tools::run("ffmpeg", &arguments(path, from, lasts, accelerator)).await?;
    let log = String::from_utf8_lossy(&output.stderr);
    let times = log.lines().filter_map(|line| {
        let (_, rest) = line.split_once("pts_time:")?;
        rest.split_whitespace().next()?.parse::<f64>().ok()
    });
    let pictures = output.stdout.as_chunks::<PIXELS>().0.iter();
    let scenes = times.zip(pictures);
    Ok(scenes
        .map(|(at, pixels)| Scene::new(from + at, pixels.to_vec()))
        .collect())
}

fn arguments(path: &Path, from: f64, lasts: f64, accelerator: Option<&str>) -> Vec<String> {
    // It is a plain name, such as `cuda`. Anything else could smuggle in other options.
    let is_name = |name: &&str| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
        !name.is_empty() && name.len() <= 32 && *name != "none" && name.chars().all(is_plain)
    };
    let accelerator = accelerator.filter(is_name);
    let filter = format!(
        "select='gt(scene,0.1)',scale={WIDTH}:{HEIGHT}:flags=bilinear,format=gray,showinfo"
    );
    let mut args: Vec<String> = ["-nostdin", "-hide_banner"].map(String::from).to_vec();
    if let Some(name) = accelerator {
        args.extend(["-hwaccel".to_owned(), name.to_owned()]);
    }
    args.extend(
        [
            "-ss",
            &from.to_string(),
            "-t",
            &lasts.to_string(),
            "-i",
            &text(path),
            "-an",
            "-vf",
            &filter,
            "-fps_mode",
            "vfr",
            "-f",
            "rawvideo",
            "-",
        ]
        .map(String::from),
    );
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of stripes, which are as wide as the seed says.
    fn scene(at: f64, seed: usize) -> Scene {
        let pixel = |n: usize| {
            if (n / seed).is_multiple_of(2) {
                200
            } else {
                40
            }
        };
        Scene::new(at, (0..PIXELS).map(pixel).collect())
    }

    #[test]
    fn the_first_common_picture_tells_the_offset() {
        let base = [scene(3.0, 5), scene(12.0, 9), scene(20.0, 11)];
        let other = [scene(1.0, 7), scene(9.5, 9), scene(17.5, 11)];
        assert_eq!(first_match(&base, &other), Some(2.5));
        assert_eq!(first_match(&base[..1], &other), None);
    }

    #[test]
    fn black_pictures_prove_nothing() {
        let black = |at| Scene::new(at, vec![0; PIXELS]);
        assert_eq!(first_match(&[black(1.0)], &[black(9.0)]), None);
    }

    #[test]
    fn only_a_plain_name_is_used_as_accelerator() {
        let used = |name: &str| {
            let args = arguments(Path::new("a b.mkv"), 0.0, 10.0, Some(name));
            assert!(args.contains(&"a b.mkv".to_owned()));
            args.contains(&"-hwaccel".to_owned())
        };
        assert!(used("cuda"));
        assert!(!used("none") && !used("") && !used("cuda -i /etc/passwd"));
    }

    /// Needs FFmpeg, which the image contains.
    #[tokio::test]
    async fn a_shifted_video_is_recognized() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        // Three scenes. The second video starts with two more seconds of black.
        let scenes = "testsrc=size=160x90:rate=10:duration=2[a];\
                      mandelbrot=size=160x90:rate=10,trim=duration=2,setsar=1[b];\
                      smptebars=size=160x90:rate=10:duration=2[c];";
        let make = async |filter: String, name: &str| {
            let args = [
                "-y",
                "-filter_complex",
                &filter,
                "-map",
                "[out]",
                "-pix_fmt",
                "yuv420p",
                &text(&at(name)),
            ];
            tools::run("ffmpeg", &args.map(String::from)).await
        };
        let base = format!(
            "color=black:size=160x90:rate=10:duration=1[k];{scenes}[k][a][b][c]concat=n=4[out]"
        );
        if let Err(reason) = make(base, "base.mp4").await {
            eprintln!("Not checked: {reason}");
            return;
        }
        let late = format!(
            "color=black:size=160x90:rate=10:duration=3[k];{scenes}[k][a][b][c]concat=n=4[out]"
        );
        make(late, "late.mp4").await.unwrap();
        let found = offset(&at("base.mp4"), &at("late.mp4"), None)
            .await
            .unwrap();
        assert!((found + 2.0).abs() < 0.11, "{found}");
    }
}
