use std::path::Path;
use std::time::Instant;
use tippfix_core::{Engine, Lang};

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().unwrap();
    let e = Engine::load(Path::new(&dir)).unwrap();
    let words: Vec<String> = args.collect();
    for w in &words {
        let t = Instant::now();
        let v = e.check_word(w, false, Some(Lang::De));
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let c = e.candidates(w, false, Some(Lang::De));
        let top: Vec<String> = c
            .iter()
            .take(4)
            .map(|c| format!("{}(k{:.2} s{:.2} f{:.1})", c.word, c.cost, c.score, c.logfreq))
            .collect();
        println!("{w:>14} -> {v:?}  [{ms:.1} ms]  {}", top.join(" "));
    }
}
