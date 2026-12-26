//! What a typed read of floats spends where: the same documents read with the number
//! converted and with the number's token taken and not converted, against the walk
//! that skips everything. Nanoseconds a float, best of the passes.
//!
//! usage: `floatparts CORPORA [PASSES]`
use parso_json::{Reader, ReadJson};
use std::hint::black_box;
use std::time::Instant;

/// A number's token taken as a reader of `f64` takes it, and a float made of where
/// it stands, so what is stored is what an `f64` is and nothing is converted.
struct Kept(#[allow(dead_code)] f64);
impl<'i> parso_json::Read<'i, parso_json::Json> for Kept {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, parso_json::Error> {
        let t = cur.pull_value()?;
        if parso_json::grammar::json::grammar::choose_value(t.kind as u8) != Some(parso_json::grammar::json::grammar::Prod::number) {
            return Err(cur.error_here("a number", "another value"));
        }
        Ok(Kept(t.start as f64))
    }
}
/// The same with the conversion, through the trait and not the derive's own arm.
struct Conv(#[allow(dead_code)] f64);
impl<'i> parso_json::Read<'i, parso_json::Json> for Conv {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, parso_json::Error> {
        <f64 as parso_json::Read<'_, parso_json::Json>>::read(cur).map(Conv)
    }
}
struct Skipped;
impl<'i> parso_json::Read<'i, parso_json::Json> for Skipped {
    fn read(cur: &mut Reader<'i>) -> Result<Self, parso_json::Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

/// `canada.json` with its coordinates as `$point`, the derive not taking a parameter.
macro_rules! canada {
    ($doc:ident, $feature:ident, $geometry:ident, $ring:ty) => {
        #[derive(ReadJson)]
        struct $doc { #[allow(dead_code)] features: Vec<$feature> }
        #[derive(ReadJson)]
        struct $feature { #[allow(dead_code)] geometry: $geometry }
        #[derive(ReadJson)]
        struct $geometry { #[allow(dead_code)] coordinates: Vec<Vec<$ring>> }
    };
}
canada!(CanadaK, FeatureK, GeometryK, Vec<Kept>);
canada!(CanadaC, FeatureC, GeometryC, Vec<Conv>);
canada!(CanadaF, FeatureF, GeometryF, Vec<f64>);
// The pairs as pairs: no vector a point.
canada!(CanadaP, FeatureP, GeometryP, (f64, f64));

fn time<T>(passes: usize, floats: usize, f: impl Fn() -> T) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..passes {
        let t = Instant::now();
        black_box(f());
        best = best.min(t.elapsed().as_nanos() as f64);
    }
    best / floats as f64
}

fn main() {
    let dir = std::env::args().nth(1).expect("corpora directory");
    let passes: usize = std::env::args().nth(2).map_or(40, |p| p.parse().expect("passes"));
    // The first figures of a run were low until the core had work behind it.
    let warm = Instant::now();
    while warm.elapsed().as_millis() < 300 {
        black_box((0..10_000u64).map(|x| black_box(x) * 3).sum::<u64>());
    }
    let text = std::fs::read_to_string(format!("{dir}/json/numbers.json")).unwrap();
    let n = parso_json::read::<Vec<f64>>(&text).unwrap().len();
    println!("numbers: {n} floats, {:.1} bytes each", text.len() as f64 / n as f64);
    println!("  scan     {:6.2}", time(passes, n, || parso_json::grammar::json::token::structural(black_box(&text)).unwrap()));
    println!("  skipped  {:6.2}", time(passes, n, || parso_json::read::<Skipped>(black_box(&text)).unwrap()));
    println!("  kept     {:6.2}", time(passes, n, || parso_json::read::<Vec<Kept>>(black_box(&text)).unwrap()));
    println!("  f64      {:6.2}", time(passes, n, || parso_json::read::<Vec<f64>>(black_box(&text)).unwrap()));
    println!("  serde    {:6.2}", time(passes, n, || serde_json::from_str::<Vec<f64>>(black_box(&text)).unwrap()));
    let text = std::fs::read_to_string(format!("{dir}/json/canada.json")).unwrap();
    let n = 111_080;
    println!("canada: {n} floats, {:.1} bytes each", text.len() as f64 / n as f64);
    println!("  scan     {:6.2}", time(passes, n, || parso_json::grammar::json::token::structural(black_box(&text)).unwrap()));
    println!("  skipped  {:6.2}", time(passes, n, || parso_json::read::<Skipped>(black_box(&text)).unwrap()));
    println!("  kept     {:6.2}", time(passes, n, || parso_json::read::<CanadaK>(black_box(&text)).unwrap()));
    println!("  conv     {:6.2}", time(passes, n, || parso_json::read::<CanadaC>(black_box(&text)).unwrap()));
    println!("  f64      {:6.2}", time(passes, n, || parso_json::read::<CanadaF>(black_box(&text)).unwrap()));
    println!("  pairs    {:6.2}", time(passes, n, || parso_json::read::<CanadaP>(black_box(&text)).unwrap()));
    println!("  serde    {:6.2}", time(passes, n, || serde_json::from_str::<parso_plan_lab::docs::Canada>(black_box(&text)).unwrap()));
    // Whether serde_json rounds as `str::parse` does: it doesn't without `float_roundtrip`.
    let ours = parso_json::read::<Vec<f64>>(&std::fs::read_to_string(format!("{dir}/json/numbers.json")).unwrap()).unwrap();
    let theirs: Vec<f64> = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/json/numbers.json")).unwrap()).unwrap();
    let off = ours.iter().zip(&theirs).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
    println!("numbers: serde_json reads {off} of {} floats to other bits than str::parse", ours.len());
    let (mut total, mut off) = (0, 0);
    let mut at = 0;
    let bytes = text.as_bytes();
    while at < bytes.len() {
        if bytes[at] == b'-' || bytes[at].is_ascii_digit() {
            let from = at;
            while at < bytes.len() && matches!(bytes[at], b'-' | b'.' | b'0'..=b'9') { at += 1; }
            let t = &text[from..at];
            if t.contains('.') {
                total += 1;
                off += (t.parse::<f64>().unwrap().to_bits() != serde_json::from_str::<f64>(t).unwrap().to_bits()) as usize;
            }
        } else { at += 1; }
    }
    println!("canada: serde_json reads {off} of {total} floats to other bits than str::parse");
}
