//! Analyses decoded WAV references and prints style cards as a JSON array.
//!
//! ```text
//! cargo run -p dsm-audio --release --example learn_reference -- \
//!     endfield "Arknights Endfield 1st Anniversary" endfield.wav \
//!     shirabe "Lycoriscoris - Shirabe" shirabe.wav
//! ```
//!
//! The tool only reads the WAV files given on the command line, extracts a
//! `dsm.audio.stylecard.v1` card for each (tempo, key, chroma, dynamics,
//! brightness, onset density, intensity curve) and prints JSON. Raw audio is
//! never copied into the repository or the product.

use std::env;

use dsm_audio::{analyze_style, read_wav_file};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.len() % 3 != 0 {
        eprintln!("usage: learn_reference <id> <title> <file.wav> [<id> <title> <file.wav> ...]");
        std::process::exit(2);
    }
    println!("[");
    let mut first = true;
    for chunk in args.chunks(3) {
        let id = &chunk[0];
        let title = &chunk[1];
        let path = &chunk[2];
        let result = read_wav_file(path).and_then(|buffer| analyze_style(id, title, &buffer));
        match result {
            Ok(card) => {
                if !first {
                    println!(",");
                }
                first = false;
                print!("  {}", card.to_json());
            }
            Err(error) => {
                eprintln!("error analysing {id} ({path}): {error}");
                std::process::exit(1);
            }
        }
    }
    println!();
    println!("]");
}
