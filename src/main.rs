use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use umayado::app;
use umayado::core::SamplePos;
use umayado::engine::Task;
use umayado::models::{Catalog, Entry, ModelSource, SelectError, Selector, Unusable};
use umayado::refuse::Refusal;

const USAGE: &str = "\
使い方: umayado <入力> --model <ASR.gguf> --vad <VAD.gguf> [-o <出力.txt>]
        umayado <入力> --model-id <ID> --vad-id <ID> [-o <出力.txt>]
        umayado --list-models [--with-sha256]

  録音を日本語の TXT に書き出します（1 行 1 発話、UTF-8、LF）。
  --model  音声認識モデル（例: Haas-616M-ja-dialogue-v1.0-Q8_0.gguf）
  --vad    音声区間検出モデル（例: silero-vad-309K-v6.2-F32.gguf）
  -o       出力先。既定は入力の拡張子を .txt に変えたもの

  モデルのフォルダーに置いた GGUF は、ファイルの場所の代わりに ID で選べます。
  --model-id     音声認識モデルの ID（--model の代わり）
  --vad-id       音声区間検出モデルの ID（--vad の代わり）
  --models       モデルのフォルダー。既定は環境変数 UMAYADO_MODELS、なければ
                 実行ファイルの隣の models
  --list-models  フォルダーにあるモデルの ID を一覧する
  --with-sha256  一覧の各ファイルを読み、内容を固定できる ID を表示する
  例: umayado recording.wav --model-id Haas-ja-v1.0-dialogue --vad-id silero-vad
  ASR と VAD は片方だけパスでも指定できます。再開時は元の両モデルを選んでください。
  ID は 組織/名前@版:量子化 の形です。1 つに決まるなら、名前のほかは省けます。
  末尾に #<SHA-256> を付けると、内容が違うファイルを使いません。
  モデルファイルは処理中、読み取り専用で開いたままにします。Windows では、
  ほかのプログラムが書き込み中や移動中のファイルは、直接パスで指定しても使えません。
";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    match parse(&mut args) {
        Ok(Command::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::List { folder, hashes }) => list(folder, hashes),
        Ok(Command::Run(job)) => run(job),
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

enum Command {
    Help,
    List {
        folder: Option<PathBuf>,
        hashes: bool,
    },
    Run(Job),
}

struct Job {
    input: PathBuf,
    model: Choice,
    vad: Choice,
    folder: Option<PathBuf>,
    output: PathBuf,
}

enum Choice {
    File(PathBuf),
    Id(Selector),
}

impl Choice {
    fn from_flags(flag: &str, file: Option<PathBuf>, id: Option<OsString>) -> Result<Self, String> {
        match (file, id) {
            (Some(path), None) => Ok(Self::File(path)),
            (None, Some(id)) => id
                .to_str()
                .and_then(Selector::parse)
                .map(Self::Id)
                .ok_or_else(|| {
                    format!(
                        "{flag}-id の値が不正です: {}（# の後ろは 64 桁の SHA-256 です）",
                        id.display()
                    )
                }),
            (None, None) => Err(format!("{flag} か {flag}-id を指定してください")),
            (Some(_), Some(_)) => Err(format!("{flag} と {flag}-id は同時に指定できません")),
        }
    }

    fn source(self, folder: &Path) -> ModelSource {
        match self {
            Self::File(path) => ModelSource::File(path),
            Self::Id(selector) => ModelSource::Managed {
                folder: folder.to_path_buf(),
                selector,
            },
        }
    }
}

fn parse(args: &mut impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut input: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut vad: Option<PathBuf> = None;
    let mut model_id: Option<OsString> = None;
    let mut vad_id: Option<OsString> = None;
    let mut folder: Option<PathBuf> = None;
    let mut listing = false;
    let mut hashes = false;
    let mut output: Option<PathBuf> = None;

    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("--model") => model = Some(value(args, "--model")?.into()),
            Some("--vad") => vad = Some(value(args, "--vad")?.into()),
            Some("--model-id") => model_id = Some(value(args, "--model-id")?),
            Some("--vad-id") => vad_id = Some(value(args, "--vad-id")?),
            Some("--models") => folder = Some(value(args, "--models")?.into()),
            Some("--list-models") => listing = true,
            Some("--with-sha256") => hashes = true,
            Some("-o" | "--output") => output = Some(value(args, "-o")?.into()),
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

    if listing {
        if input.is_some()
            || output.is_some()
            || model.is_some()
            || vad.is_some()
            || model_id.is_some()
            || vad_id.is_some()
        {
            return Err("--list-models と文字起こしの指定は併用できません".into());
        }
        return Ok(Command::List { folder, hashes });
    }
    if hashes {
        return Err("--with-sha256 には --list-models が必要です".into());
    }
    let input = input.ok_or_else(|| String::from("入力ファイルを指定してください"))?;
    let model = Choice::from_flags("--model", model, model_id)?;
    let vad = Choice::from_flags("--vad", vad, vad_id)?;
    let output = output.unwrap_or_else(|| input.with_extension("txt"));
    Ok(Command::Run(Job {
        input,
        model,
        vad,
        folder,
        output,
    }))
}

fn value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString, String> {
    args.next()
        .ok_or_else(|| format!("{flag} の値を指定してください"))
}

fn list(folder: Option<PathBuf>, hashes: bool) -> ExitCode {
    let found = program_folder().and_then(|program| {
        let configured = configured_folder(folder);
        let is_default = configured.is_none();
        let folder = configured.unwrap_or_else(|| program.join("models"));
        if is_default && matches!(folder.try_exists(), Ok(false)) {
            return Ok((folder, Catalog::default()));
        }
        let catalog = Catalog::scan(&folder).map_err(Refusal::Model)?;
        Ok((folder, catalog))
    });
    let (folder, mut catalog) = match found {
        Ok(found) => found,
        Err(refusal) => return fail(&refusal),
    };
    println!("モデルのフォルダー: {}", folder.display());
    if catalog.models.is_empty() {
        println!("使えるモデルはありません。");
    }
    for (task, title) in [
        (Some(Task::Recognition), "音声認識（--model-id）"),
        (Some(Task::Detection), "音声区間検出（--vad-id）"),
        (None, "umayado では使わないモデル"),
    ] {
        let mut title = Some(title);
        for entry in catalog.models.iter().filter(|entry| entry.task() == task) {
            if let Some(title) = title.take() {
                println!("\n{title}");
            }
            if let Err(error) = show(entry, hashes) {
                let reason = match error {
                    SelectError::Changed { detail, .. } => detail,
                    other => other.to_string(),
                };
                catalog.unusable.push(Unusable {
                    path: entry.path().to_path_buf(),
                    reason,
                });
            }
        }
    }
    catalog.unusable.sort_by(|a, b| a.path.cmp(&b.path));
    if !catalog.unusable.is_empty() {
        println!("\n使えないファイル");
    }
    for file in &catalog.unusable {
        println!("  {}\n    {}", file.path.display(), file.reason);
    }
    ExitCode::SUCCESS
}

fn show(entry: &Entry, hashes: bool) -> Result<(), SelectError> {
    let task = match (entry.task(), entry.task_name()) {
        (Some(_), _) => String::new(),
        (None, name) => format!("（{}）", name.unwrap_or("種類の記載なし")),
    };
    let id = if hashes {
        entry.selector()?.to_string()
    } else {
        entry.id()
    };
    println!("  {id}{task}\n    {}", entry.path().display());
    Ok(())
}

fn run(job: Job) -> ExitCode {
    let mut progress = Progress::new();
    let program = match program_folder() {
        Ok(path) => path,
        Err(refusal) => return fail(&refusal),
    };
    let folder = configured_folder(job.folder).unwrap_or_else(|| program.join("models"));
    let outcome = app::transcribe(
        &job.input,
        job.model.source(&folder),
        job.vad.source(&folder),
        &job.output,
        &program.join("speech.dll"),
        &mut |at, duration| progress.update(at.seconds(), duration.map(SamplePos::seconds)),
    );
    progress.finish();
    match outcome {
        Ok(summary) => {
            if let Some(damage) = summary.damage {
                eprintln!(
                    "警告: 読めなかった箇所が {} 件あります（最初の位置 {}）。その部分の発話は書き起こしに含まれていません。",
                    damage.count,
                    clock(damage.first_at.seconds())
                );
            }
            if summary.recalled > 0 {
                eprintln!(
                    "前回の続きから再開しました（{} 区間の認識結果を使いました）。",
                    summary.recalled
                );
            }
            eprintln!(
                "完了: {} 発話 / {} の音声 → {}",
                summary.count,
                clock(summary.length.seconds()),
                summary.output.display()
            );
            ExitCode::SUCCESS
        }
        Err(refusal) => fail(&refusal),
    }
}

fn fail(refusal: &Refusal) -> ExitCode {
    eprintln!("エラー: {refusal}");
    ExitCode::from(refusal.exit_code())
}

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

fn configured_folder(given: Option<PathBuf>) -> Option<PathBuf> {
    given.or_else(|| {
        std::env::var_os("UMAYADO_MODELS")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
}

fn program_folder() -> Result<PathBuf, Refusal> {
    let exe = std::env::current_exe().map_err(|error| Refusal::Engine {
        detail: format!("実行ファイルの場所を調べられません: {error}"),
    })?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| Refusal::Engine {
            detail: format!("実行ファイルの場所がありません: {}", exe.display()),
        })
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}
