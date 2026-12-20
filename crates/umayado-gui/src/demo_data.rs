use std::path::PathBuf;

use umayado_core::speakers::{Recognition, Turn};
use umayado_core::{RATE, SamplePos, Span};
use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::{HeardRegion, SettledTurns};
use umayado_ui_model::protocol::{Summary, WorkerEvent};

pub(crate) const FIXTURE_OFFSET_S: u64 = 36 * 60 + 12;
pub(crate) const FIXTURE_TOTAL_S: u64 = 60 * 60 + 32 * 60 + 18;
pub(crate) const DEMO_INPUT: &str = "demo/2026-12-08_座談会_街の本屋.m4a";

pub(crate) fn demo_input_path() -> PathBuf {
    PathBuf::from(DEMO_INPUT)
}

pub(crate) struct DemoModel {
    pub id: &'static str,
    pub file: &'static str,
}

pub(crate) struct DemoCatalog {
    pub asr: Vec<DemoModel>,
    pub vad: Vec<DemoModel>,
    pub diarization: Vec<DemoModel>,
}

pub(crate) fn demo_catalog() -> DemoCatalog {
    DemoCatalog {
        asr: vec![
            DemoModel {
                id: "demo/parakeet-ja@v1.0:Q8_0",
                file: "demo/parakeet-ja.gguf",
            },
            DemoModel {
                id: "demo/haas-ja@v1.0:Q8_0",
                file: "demo/haas-ja.gguf",
            },
        ],
        vad: vec![DemoModel {
            id: "demo/silero-vad@v6.2:F32",
            file: "demo/silero-vad.gguf",
        }],
        diarization: vec![
            DemoModel {
                id: "demo/pyannote-diarization@v1.0:Q8_0",
                file: "demo/pyannote-diarization.gguf",
            },
            DemoModel {
                id: "demo/nemotron-diarization@v1.0:Q8_0",
                file: "demo/nemotron-diarization.gguf",
            },
        ],
    }
}

pub(crate) fn demo_catalog_missing_asr() -> DemoCatalog {
    let catalog = demo_catalog();
    DemoCatalog {
        asr: Vec::new(),
        vad: catalog.vad,
        diarization: catalog.diarization,
    }
}

pub(crate) fn demo_catalog_many() -> DemoCatalog {
    DemoCatalog {
        asr: vec![
            DemoModel {
                id: "demo/parakeet-ja@v1.0:Q8_0",
                file: "demo/parakeet-ja.gguf",
            },
            DemoModel {
                id: "demo/haas-ja@v1.0:Q8_0",
                file: "demo/haas-ja.gguf",
            },
            DemoModel {
                id: "demo/haas-ja-dialogue@v1.0:F16",
                file: "demo/haas-ja-dialogue.gguf",
            },
            DemoModel {
                id: "demo/whisper-large-ja-long-recording-finetune@v3.1:Q5_K_M",
                file: "demo/whisper-large-ja.gguf",
            },
        ],
        vad: vec![
            DemoModel {
                id: "demo/silero-vad@v6.2:F32",
                file: "demo/silero-vad.gguf",
            },
            DemoModel {
                id: "demo/silero-vad@v5.1:F32",
                file: "demo/silero-vad-5.gguf",
            },
            DemoModel {
                id: "demo/other-vad@v1.0:F16",
                file: "demo/other-vad.gguf",
            },
        ],
        diarization: vec![
            DemoModel {
                id: "demo/pyannote-diarization@v1.0:Q8_0",
                file: "demo/pyannote-diarization.gguf",
            },
            DemoModel {
                id: "demo/nemotron-diarization@v1.0:Q8_0",
                file: "demo/nemotron-diarization.gguf",
            },
            DemoModel {
                id: "demo/nemotron-diarization@v1.0:F16",
                file: "demo/nemotron-diarization.gguf",
            },
        ],
    }
}

struct Line {
    gap_s: u64,
    speakers: &'static [u32],
    text: &'static str,
}

const LINES: [Line; 36] = [
    Line {
        gap_s: 0,
        speakers: &[1],
        text: "じゃあ次の話題に行きましょうか。棚の話、さっき少し出ましたけど。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "はい。棚はですね、うちは開店したときに全部自分たちで作ったんです。だから高さが微妙に揃ってなくて、文庫の段だけちょっと余るんですよ。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "あれ、わざとじゃなかったんですか。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "わざとじゃないです。",
    },
    Line {
        gap_s: 1,
        speakers: &[2, 3],
        text: "あはは、そうなんですね。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "でもその余ったところに小さい札が置いてあるじゃないですか。あれを読むのが好きで通ってるっていう人、けっこういますよね。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "ありがたいことに。最初は隙間を埋めるためだったんですけど、書いてるうちにだんだん長くなってきて、いまは札というより手紙みたいになってます。",
    },
    Line {
        gap_s: 2,
        speakers: &[3],
        text: "うちの店だと、札を書く時間がまず取れないんですよね。検品して、返品作って、レジに入って、気がつくともう夕方で。",
    },
    Line {
        gap_s: 0,
        speakers: &[3],
        text: "なので、書ける人が書けるときに書く、っていう緩いやり方にしました。POPは月に10枚くらいです。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "それは何人くらいで回してるんですか。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "社員が二人と、アルバイトが四人です。土日は学生さんが入ってくれるので、平日の昼がいちばん薄いですね。",
    },
    Line {
        gap_s: 1,
        speakers: &[],
        text: "（笑い声）",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "平日の昼が薄いっていうのは、お客さんのほうも、ですか。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "お客さんは逆で、平日の昼に来る方のほうが長くいてくださるんです。一時間くらいかけて一周して、最後に一冊だけ買っていかれる。そういう方の顔はだいたい覚えてます。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "わかります。うちもそうです。",
    },
    Line {
        gap_s: 1,
        speakers: &[1, 2],
        text: "そうですよね、やっぱり。",
    },
    Line {
        gap_s: 2,
        speakers: &[2],
        text: "で、その方たちが何を見てるかっていうと、新刊の台じゃなくて、奥の棚なんですよ。だから奥の棚が三か月動いてないと、すぐにばれます。「ここ、変わってないね」って言われる。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "厳しいですね。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "厳しいです。でも、言ってもらえるうちはまだ大丈夫だと思ってます。黙って来なくなるのがいちばんこわいので。",
    },
    Line {
        gap_s: 2,
        speakers: &[3],
        text: "それで言うと、去年ちょっと大きく棚を動かしたんです。旅行書を半分に減らして、そのぶん地元の歴史と、あと料理の棚を広げました。数字だけ見ると旅行書はそこまで落ちてなかったので、社内では反対もあったんですけど、実際に棚の前に立ってる人を見てると、旅行書は手に取って戻す人がほとんどで、料理は開いたまま五分くらい読んでる人が多かったんですよ。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "なるほど、数字に出てこない部分を見ていたと。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "そうですね。まあ、勘と言われればそれまでなんですけど。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "結果としてはどうだったんですか。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "半年で見ると、料理は一・四倍くらいになりました。地元の歴史のほうは、売れ方はゆっくりなんですけど、返品がほとんど出ないんです。",
    },
    Line {
        gap_s: 1,
        speakers: &[1, 3],
        text: "あ、それは大きい。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "返品が出ないのは、本当に大きいですよ。うちみたいな小さい店だと、返品の箱を作る時間でもう一棚触れますから。",
    },
    Line {
        gap_s: 2,
        speakers: &[1],
        text: "ちょっと角度を変えて、仕入れの話も聞いていいですか。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "はい。うちは取次さんからの配本はほとんど止めてもらっていて、基本的には自分たちで一冊ずつ選んで注文してます。",
    },
    Line {
        gap_s: 0,
        speakers: &[2],
        text: "そのかわり、入ってくるまでに時間がかかるので、お客さんには「来週また来てください」ってお願いすることになるんですけど、意外とみなさん待ってくれるんですよね。むしろ、届いたら電話してねって言って、そのついでに別の本も頼んでいかれたりして。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "うちは配本と注文が半々です。",
    },
    Line {
        gap_s: 0,
        speakers: &[3],
        text: "全部自分で選べたらいいなとは思うんですけど、六十坪あると、それだけで棚を埋めるのは現実的じゃなくて。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "六十坪を二人で選ぶのは、たしかに大変ですよね。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "ただ、配本で来た本の中に、自分では絶対に選ばなかったのに売れる本があるんですよ。そういうのが面白くて、完全には止められないんです。",
    },
    Line {
        gap_s: 1,
        speakers: &[1],
        text: "次の号では、その売れた本の棚を写真で見せてもらえますか。",
    },
    Line {
        gap_s: 1,
        speakers: &[2],
        text: "もちろんです。朝の光で撮ると棚の色がよく出るので、開店前にお願いします。",
    },
    Line {
        gap_s: 1,
        speakers: &[3],
        text: "では今日はこのへんで。ありがとうございました。",
    },
];

pub(crate) struct ScriptRegion {
    pub span: Span,
    pub speakers: Vec<u32>,
    pub text: &'static str,
}

fn duration_s(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    chars.div_ceil(6).max(3)
}

fn build_script(offset_s: u64) -> Vec<ScriptRegion> {
    let mut regions = Vec::with_capacity(LINES.len());
    let mut cursor = offset_s;
    for line in LINES {
        cursor = cursor.saturating_add(line.gap_s);
        let start = cursor;
        let end = start.saturating_add(duration_s(line.text));
        cursor = end;
        let Some(span) = Span::new(
            SamplePos::new(start.saturating_mul(u64::from(RATE))),
            SamplePos::new(end.saturating_mul(u64::from(RATE))),
        ) else {
            continue;
        };
        regions.push(ScriptRegion {
            span,
            speakers: line.speakers.to_vec(),
            text: line.text,
        });
    }
    regions
}

pub(crate) fn fixture_script() -> Vec<ScriptRegion> {
    build_script(FIXTURE_OFFSET_S)
}

pub(crate) fn live_script() -> Vec<ScriptRegion> {
    build_script(2)
}

pub(crate) fn live_total(script: &[ScriptRegion]) -> SamplePos {
    let end = script
        .last()
        .map_or(SamplePos::new(u64::from(RATE)), |region| region.span.end());
    end.after(8 * u64::from(RATE))
}

pub(crate) fn heard_region(index: usize, script: &[ScriptRegion]) -> HeardRegion {
    let region = &script[index];
    HeardRegion {
        span: region.span,
        heard: Recognition::from(region.text.to_owned()),
    }
}

pub(crate) fn region_turns(index: usize, script: &[ScriptRegion]) -> Vec<Turn> {
    let region = &script[index];
    region
        .speakers
        .iter()
        .map(|&speaker| Turn {
            span: region.span,
            speaker,
        })
        .collect()
}

pub(crate) fn fixture_events() -> Vec<WorkerEvent> {
    let script = fixture_script();
    let total = SamplePos::new(FIXTURE_TOTAL_S * u64::from(RATE));
    let mut events = Vec::new();
    events.push(WorkerEvent::Ready);
    events.push(WorkerEvent::Progress(Progress {
        decoded: SamplePos::ZERO,
        total: Some(total),
        replayed: false,
    }));
    let mut settled = 0usize;
    for index in 0..script.len() {
        events.push(WorkerEvent::RegionHeard(heard_region(index, &script)));
        let settle_until = index.saturating_sub(1);
        if settle_until > settled {
            let mut turns = Vec::new();
            let mut watermark = SamplePos::ZERO;
            while settled < settle_until {
                turns.extend(region_turns(settled, &script));
                watermark = script[settled].span.end();
                settled += 1;
            }
            events.push(WorkerEvent::TurnsSettled(SettledTurns { turns, watermark }));
        }
        if index % 6 == 0 {
            let fraction = (index + 1) as u64;
            let decoded =
                SamplePos::new(total.index().saturating_mul(fraction) / script.len() as u64);
            events.push(WorkerEvent::Progress(Progress {
                decoded,
                total: Some(total),
                replayed: false,
            }));
        }
    }
    let mut turns = Vec::new();
    while settled < script.len() {
        turns.extend(region_turns(settled, &script));
        settled += 1;
    }
    events.push(WorkerEvent::TurnsSettled(SettledTurns {
        turns,
        watermark: total,
    }));
    events.push(WorkerEvent::Progress(Progress {
        decoded: total,
        total: Some(total),
        replayed: false,
    }));
    events.push(WorkerEvent::Finished(Summary {
        lines: script.len() as u64,
        length: total,
        skipped: None,
    }));
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_spans_are_ordered_and_inside_the_live_total() {
        let script = live_script();
        assert_eq!(script.len(), 36);
        let total = live_total(&script);
        let mut last_end = SamplePos::ZERO;
        for region in &script {
            assert!(region.span.start() >= last_end);
            assert!(region.span.start() < region.span.end());
            last_end = region.span.end();
        }
        assert!(last_end < total);
        assert_eq!(region_turns(11, &script).len(), 0);
        assert_eq!(region_turns(4, &script).len(), 2);
    }

    #[test]
    fn fixture_events_settle_every_region_and_finish() {
        let events = fixture_events();
        assert!(matches!(events.first(), Some(WorkerEvent::Ready)));
        assert!(matches!(events.last(), Some(WorkerEvent::Finished(_))));
        let heard = events
            .iter()
            .filter(|event| matches!(event, WorkerEvent::RegionHeard(_)))
            .count();
        assert_eq!(heard, fixture_script().len());
        let settled_turns: usize = events
            .iter()
            .filter_map(|event| match event {
                WorkerEvent::TurnsSettled(settled) => Some(settled.turns.len()),
                _ => None,
            })
            .sum();
        let script = fixture_script();
        let expected_turns: usize = (0..script.len())
            .map(|index| region_turns(index, &script).len())
            .sum();
        assert_eq!(settled_turns, expected_turns);
    }
}
