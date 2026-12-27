//! Finds out how much later or earlier a dub starts, by comparing its sound with that of another
//! version. The voices differ, but music and effects are the same recording. Dubs often have
//! another intro of the publisher, or none.

use std::path::Path;
use std::sync::Arc;

use super::tools::{self, text};

/// Samples per second. Enough to be exact to a quarter of a millisecond.
const RATE: usize = 4000;
/// The sound that is searched for in the other version.
const PIECE: usize = 40 * RATE;
/// How far away from its own place a piece is searched for.
const REACH: usize = 60 * RATE;
const PIECES: usize = 8;
/// How far the best match of a piece has to stand out. Without a match, this is about 1.
const CLEAR: f32 = 1.5;
/// Places that differ by less are the same shift, in seconds.
const SAME: f64 = 0.1;

/// The sound of a track with one channel.
pub struct Sound(Vec<i16>);

impl Sound {
    pub async fn of(track: &Path) -> Result<Self, String> {
        let args = [
            "-nostdin",
            "-v",
            "error",
            "-i",
            &text(track),
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "s16le",
            "-",
        ];
        let output = tools::run("ffmpeg", &args.map(String::from)).await?;
        let samples = output.stdout.as_chunks::<2>().0.iter();
        Ok(Self(
            samples.map(|bytes| i16::from_le_bytes(*bytes)).collect(),
        ))
    }
}

/// The seconds by which `other` has to be moved to fit `base`.
pub async fn offset(base: Arc<Sound>, other: Sound) -> Result<f64, String> {
    let shifts = tokio::task::spawn_blocking(move || shifts(&base.0, &other.0));
    common(shifts.await.map_err(|error| error.to_string())?)
}

/// The shift in seconds at several places of the track, where it is clear.
fn shifts(base: &[i16], other: &[i16]) -> Vec<Option<f64>> {
    let length = PIECE.min(base.len());
    let pieces = (2 * base.len() / PIECE).clamp(1, PIECES);
    let place = |piece: usize| (base.len() - length) * piece / (pieces - 1).max(1);
    let shift = |start: usize| {
        let from = start.saturating_sub(REACH).min(other.len());
        let to = (start + length + REACH).min(other.len());
        let found = find(&base[start..start + length], &other[from..to])?;
        Some((start as f64 - from as f64 - found as f64) / RATE as f64)
    };
    (0..pieces).map(|piece| shift(place(piece))).collect()
}

/// The shift that most places agree on.
fn common(shifts: Vec<Option<f64>>) -> Result<f64, String> {
    let needed = shifts.len().min(3);
    let mut clear: Vec<f64> = shifts.into_iter().flatten().collect();
    clear.sort_by(f64::total_cmp);
    if clear.len() < needed {
        return Err("The sound of both versions has too little in common.".into());
    }
    let middle = clear[clear.len() / 2];
    let agreeing = clear.iter().filter(|shift| (*shift - middle).abs() < SAME);
    // A song that is repeated can mislead one place.
    if agreeing.count() * 4 < clear.len() * 3 {
        let (least, most) = (clear[0], clear[clear.len() - 1]);
        return Err(format!(
            "The versions are cut differently: between {least:.2} s and {most:.2} s off."
        ));
    }
    Ok(middle)
}

/// Where in `sound` a piece begins, in samples. Negative if its beginning is missing there.
///
/// This is a cross-correlation in which every frequency counts the same (GCC-PHAT). It finds the
/// same recording even below loud voices.
fn find(piece: &[i16], sound: &[i16]) -> Option<i64> {
    let length = (piece.len() + sound.len()).next_power_of_two();
    // Both are real numbers, so one transformation does for both.
    let number = |samples: &[i16], at: usize| samples.get(at).map_or(0.0, |s| f32::from(*s));
    let mut values: Vec<Complex> = (0..length)
        .map(|at| Complex(number(piece, at), number(sound, at)))
        .collect();
    let turns = turns(length);
    transform(&mut values, &turns);
    let spectrum = |at: usize| {
        let (a, b) = (values[at], values[(length - at) % length]);
        let piece = Complex((a.0 + b.0) / 2.0, (a.1 - b.1) / 2.0);
        let sound = Complex((a.1 + b.1) / 2.0, (b.0 - a.0) / 2.0);
        // The product of the sound with the conjugated piece.
        sound.times(Complex(piece.0, -piece.1))
    };
    let mut products: Vec<Complex> = (0..length).map(spectrum).collect();
    let loudness = |value: &Complex| value.0.hypot(value.1);
    let average = products.iter().map(loudness).sum::<f32>() / length as f32;
    if average <= 0.0 {
        return None;
    }
    for product in &mut products {
        let weight = 1.0 / (loudness(product) + average * 1e-3);
        // Conjugated, because that makes the next transformation the way back.
        *product = Complex(product.0 * weight, -product.1 * weight);
    }
    transform(&mut products, &turns);

    let likeness = |at: usize| products[at].0.abs();
    let best = (0..length).max_by(|a, b| likeness(*a).total_cmp(&likeness(*b)))?;
    // The best match is not one sample wide.
    let is_apart = |at: &usize| {
        let distance = at.abs_diff(best);
        distance.min(length - distance) > RATE / 50
    };
    let next = (0..length).filter(is_apart).map(likeness);
    let next = next.max_by(f32::total_cmp)?;
    let position = match best < sound.len() {
        true => best as i64,
        false => best as i64 - length as i64,
    };
    (likeness(best) > CLEAR * next).then_some(position)
}

#[derive(Clone, Copy)]
struct Complex(f32, f32);

impl Complex {
    fn times(self, other: Self) -> Self {
        Self(
            self.0 * other.0 - self.1 * other.1,
            self.0 * other.1 + self.1 * other.0,
        )
    }
}

/// The first half of the unit circle in `length / 2` steps.
fn turns(length: usize) -> Vec<Complex> {
    let angle = |at: usize| -std::f64::consts::TAU * at as f64 / length as f64;
    let turn = |at| Complex(angle(at).cos() as f32, angle(at).sin() as f32);
    (0..length / 2).map(turn).collect()
}

/// The Fourier transformation. The number of values has to be a power of two above 1.
fn transform(values: &mut [Complex], turns: &[Complex]) {
    let length = values.len();
    let unused_bits = usize::BITS - length.trailing_zeros();
    for at in 0..length {
        let other = at.reverse_bits() >> unused_bits;
        if other > at {
            values.swap(at, other);
        }
    }
    let mut half = 1;
    while half < length {
        let step = length / (2 * half);
        for block in values.chunks_exact_mut(2 * half) {
            let (first, second) = block.split_at_mut(half);
            let turns = turns.iter().step_by(step);
            for ((a, b), turn) in first.iter_mut().zip(second).zip(turns) {
                let turned = b.times(*turn);
                *b = Complex(a.0 - turned.0, a.1 - turned.1);
                *a = Complex(a.0 + turned.0, a.1 + turned.1);
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise that is the same for the same seed.
    fn noise(seed: u64, seconds: usize, loudness: i64) -> Vec<i16> {
        let mut state = seed;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as i64 % (2 * loudness) - loudness) as i16
        };
        (0..seconds * RATE).map(|_| next()).collect()
    }

    fn mixed(a: &[i16], b: &[i16]) -> Vec<i16> {
        a.iter().zip(b).map(|(a, b)| a + b).collect()
    }

    #[test]
    fn music_is_found_below_other_voices() {
        let music = noise(1, 20, 2000);
        let original = mixed(&music, &noise(2, 20, 8000));
        let dub = mixed(&music, &noise(3, 20, 8000));
        let late = [vec![0; 3 * RATE], dub.clone()].concat();
        assert_eq!(shifts(&original, &late), [Some(-3.0)]);
        assert_eq!(shifts(&original, &dub[RATE / 2..]), [Some(0.5)]);
        assert_eq!(shifts(&original, &noise(4, 20, 8000)), [None]);
        assert_eq!(shifts(&original, &vec![0; 20 * RATE]), [None]);
        assert_eq!(shifts(&original, &[]), [None]);
    }

    #[test]
    fn most_places_have_to_agree() {
        let shift = |shifts: &[Option<f64>]| common(shifts.to_vec());
        assert_eq!(
            shift(&[Some(2.5), Some(2.51), Some(2.5), None, None]),
            Ok(2.5)
        );
        // One place was misled by a song that is repeated.
        assert_eq!(
            shift(&[Some(2.0), Some(2.0), Some(31.0), Some(2.0)]),
            Ok(2.0)
        );
        assert_eq!(shift(&[Some(1.0)]), Ok(1.0));
        assert!(shift(&[Some(2.5), Some(2.5), None, None, None]).is_err());
        let cut = shift(&[Some(0.0), Some(0.0), Some(5.0), Some(5.0)]);
        assert!(cut.unwrap_err().contains("cut differently"));
    }

    /// Needs two tracks of the same episode, for example in Japanese and English.
    #[tokio::test]
    #[ignore = "needs CRUNCHARR_DUBS, the paths of two tracks with a semicolon between them"]
    async fn real_dubs_can_be_compared() {
        let given = std::env::var("CRUNCHARR_DUBS").unwrap();
        let (base, other) = given.split_once(';').unwrap();
        let base = Arc::new(Sound::of(Path::new(base)).await.unwrap());
        let other = Sound::of(Path::new(other)).await.unwrap();
        println!("{:?}", offset(base, other).await);
    }
}
