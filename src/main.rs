//! `umayado <input> --model <asr.gguf> --vad <vad.gguf> [-o <out.txt>]`
//!
//! One recording in, one Japanese TXT transcript out.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use umayado::app;
use umayado::refuse::Refusal;

const USAGE: &str = "\
使い方: umayado <入力> --model <ASR.gguf> --vad <VAD.gguf> [-o <出力.txt>]

  録音を日本語の TXT に書き出します（1 行 1 発話、UTF-8、LF）。
  --model  音声認識モデル（例: Haas-616M-ja-dialogue-v1.0-Q8_0.gguf）
  --vad    音声区間検出モデル（例: silero-vad-309K-v6.2-F32.gguf）
  -o       出力先。既定は入力の拡張子を .txt に変えたもの
";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    match parse(&mut args) {
        Ok(Command::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Run(job)) => run(&job),
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

enum Command {
    Help,
    Run(Job),
}

struct Job {
    input: PathBuf,
    model: PathBuf,
    vad: PathBuf,
    output: PathBuf,
}

fn parse(args: &mut impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut input: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut vad: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;

    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("--model") => model = Some(value(args, "--model")?),
            Some("--vad") => vad = Some(value(args, "--vad")?),
            Some("-o" | "--output") => output = Some(value(args, "-o")?),
            Some(flag) if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("不明なオプションです: {flag}"));
            }
            _ => {
                if input.is_some() {
                    return Err(String::from("入力ファイルは 1 つだけ指定してください"));
                }
                input = Some(PathBuf::from(argument));
            }
        }
    }

    let input = input.ok_or_else(|| String::from("入力ファイルを指定してください"))?;
    let model = model.ok_or_else(|| String::from("--model を指定してください"))?;
    let vad = vad.ok_or_else(|| String::from("--vad を指定してください"))?;
    let output = output.unwrap_or_else(|| input.with_extension("txt"));
    Ok(Command::Run(Job {
        input,
        model,
        vad,
        output,
    }))
}

fn value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<PathBuf, String> {
    args.next()
        .map(PathBuf::from)
        .ok_or_else(|| format!("{flag} の値を指定してください"))
}

fn run(job: &Job) -> ExitCode {
    let mut progress = Progress::new();
    let dll = match dll_path() {
        Ok(path) => path,
        Err(refusal) => return fail(&refusal, &mut progress),
    };
    let outcome = app::transcribe(
        &job.input,
        &job.model,
        &job.vad,
        &job.output,
        &dll,
        &mut |seconds, duration| progress.update(seconds, duration),
    );
    progress.finish();
    match outcome {
        Ok(summary) => {
            if let Some(damage) = summary.damage {
                eprintln!(
                    "警告: 読み飛ばしたデータが {} 件あります（最初の位置 {}）。末尾が切れている可能性があります。",
                    damage.count,
                    clock(damage.first_at)
                );
            }
            eprintln!(
                "完了: {} 発話 / {} の音声 → {}",
                summary.count,
                clock(summary.seconds),
                summary.output.display()
            );
            ExitCode::SUCCESS
        }
        Err(refusal) => fail(&refusal, &mut progress),
    }
}

fn fail(refusal: &Refusal, progress: &mut Progress) -> ExitCode {
    progress.finish();
    eprintln!("エラー: {refusal}");
    ExitCode::from(refusal.exit_code())
}

/// Progress on stderr, one line rewritten in place, only on a terminal.
struct Progress {
    interactive: bool,
    printed: bool,
    last_second: f64,
}

impl Progress {
    fn new() -> Self {
        Self {
            interactive: std::io::stderr().is_terminal(),
            printed: false,
            last_second: -1.0,
        }
    }

    fn update(&mut self, seconds: f64, duration: Option<f64>) {
        if !self.interactive || seconds - self.last_second < 1.0 {
            return;
        }
        self.last_second = seconds;
        self.printed = true;
        match duration {
            Some(total) if total > 0.0 => {
                let percent = (seconds / total * 100.0).min(100.0);
                eprint!("\r{} / {} ({percent:>3.0}%)", clock(seconds), clock(total));
            }
            _ => eprint!("\r{}", clock(seconds)),
        }
    }

    fn finish(&mut self) {
        if self.printed {
            eprintln!();
            self.printed = false;
        }
    }
}

/// The engine lives beside the executable, so an installed umayado carries it.
fn dll_path() -> Result<PathBuf, Refusal> {
    let exe = std::env::current_exe().map_err(|error| Refusal::Engine {
        detail: format!("実行ファイルの場所を調べられません: {error}"),
    })?;
    let directory = exe.parent().ok_or_else(|| Refusal::Engine {
        detail: format!("実行ファイルの場所がありません: {}", exe.display()),
    })?;
    Ok(directory.join("speech.dll"))
}

/// Seconds as `m:ss` or `h:mm:ss`.
fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}
