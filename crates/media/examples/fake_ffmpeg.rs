//! Stand-in for ffmpeg used only by the tests.
//!
//! Writes the arguments to the output, one per line, followed by the content of
//! the inputs. With a `fake-fail` file next to the executable it fails; with
//! `fake-hang` it never finishes.

use std::{env, fs, process::exit, thread, time::Duration};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args == ["-version"] {
        println!("ffmpeg version fake");
        return;
    }
    let executable = env::current_exe().unwrap();
    if executable.with_file_name("fake-fail").exists() {
        eprintln!("simulated failure");
        exit(1);
    }
    if executable.with_file_name("fake-hang").exists() {
        thread::sleep(Duration::from_secs(60));
    }
    let mut output = format!("{}\n", args.join("\n")).into_bytes();
    for pair in args.windows(2).filter(|pair| pair[0] == "-i") {
        output.extend(b"\n[input]\n");
        let content = fs::read(&pair[1]).unwrap();
        output.extend(&content);
        if pair[1].ends_with(".ffconcat") {
            for line in String::from_utf8(content).unwrap().lines() {
                if let Some(name) = line.strip_prefix("file ") {
                    output.extend(b"\n[part]\n");
                    output.extend(fs::read(name).unwrap());
                }
            }
        }
    }
    fs::write(args.last().unwrap(), output).unwrap();
}
