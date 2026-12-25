//! テキストパッドの補助プロセスとのやり取り。入力メソッドが補助プロセスの標準入力に `Request` を、
//! 補助プロセスが標準出力に `Reply` を、どちらも 1 行の JSON で書く。
//!
//! エディターを入力メソッドと同じプロセスに開くと、エディターでの打鍵が同じプロセスの入力メソッドへの
//! 問い合わせになり、メインスレッドが自分の返事を待って止まる。そのため、エディターは別のプロセスにする。

use serde::{Deserialize, Serialize};

/// 補助プロセスのバンドル ID。入力メソッドは、この入力先ではテキストパッドを開き直さない。
pub const HELPER_BUNDLE_ID: &str = "com.cyberneura.KayoijiTextpad";

/// 画面上の矩形。主画面の左上が原点の論理ピクセル。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// エディターを開く。`session` は開くたびに変わる番号で、`Reply` にそのまま返す。
    /// `seed` はエディターの初めの内容、`anchor` は入力先の未確定文字列の位置、
    /// `target_pid` は閉じた時に前面に戻すアプリ。
    /// 開く時に入力中だった未確定文字列を、入力メソッドが確定前のままエディターに出し直す時は、その文字列を
    /// `seed` に入れない (前に開いた時に出し直せなかった文字列だけが入る)。
    Open {
        session: u64,
        seed: String,
        anchor: Option<Anchor>,
        target_pid: Option<i32>,
    },
    /// 単語登録のウインドウを開く。返事はしない。`target_pid` は閉じた時に前面に戻すアプリ。
    Dictionary { target_pid: Option<i32> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// エディターを閉じた。`text` があれば、入力先に流し込む。`session` は開いた時の番号。
    /// 入力メソッドは、今開いているのと違う番号の返事を捨てる。
    Finished { session: u64, text: Option<String> },
    /// エディターが、開く指示のとおりの内容になって、入力を受けられるようになった。入力メソッドは、
    /// 開く時に取り出した未確定文字列を、この後でエディターに出し直す。先に出すと、エディターが
    /// 内容を作り直す時に消える。
    Ready { session: u64 },
}

/// 1 行に書く形。改行を含む文章も、JSON の中ではエスケープされて 1 行になる。
pub fn encode<T: Serialize>(message: &T) -> String {
    serde_json::to_string(message).expect("textpad messages serialize")
}

pub fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
    serde_json::from_str(line.trim_end()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_with_line_breaks_fit_on_one_line() {
        // Arrange
        let request = Request::Open {
            session: 3,
            seed: "一行目\n二行目".to_string(),
            anchor: Some(Anchor {
                x: 10.0,
                y: 20.0,
                width: 2.0,
                height: 18.0,
            }),
            target_pid: Some(42),
        };
        let reply = Reply::Finished {
            session: 3,
            text: Some("送る\n文章".to_string()),
        };

        // Act
        let request_line = encode(&request);
        let reply_line = encode(&reply);

        // Assert
        assert_eq!(decode::<Reply>(&encode(&Reply::Ready { session: 3 })), Some(Reply::Ready { session: 3 }));
        assert!(!request_line.contains('\n') && !reply_line.contains('\n'));
        assert_eq!(decode::<Request>(&format!("{request_line}\n")), Some(request));
        assert_eq!(decode::<Reply>(&reply_line), Some(reply));
        assert_eq!(
            decode::<Reply>("{\"type\":\"finished\",\"session\":1,\"text\":null}"),
            Some(Reply::Finished { session: 1, text: None })
        );
        assert_eq!(decode::<Reply>("not json"), None);
    }
}
