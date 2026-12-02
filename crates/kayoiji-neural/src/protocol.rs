//! 補助プロセスとのやり取り。どちらの向きも、1 行に 1 つの JSON。
//!
//! 補助プロセスは、モデルを読み込んだら最初に `Hello` を書く。その後は、標準入力の `Request` を読み、
//! 選んだ表記を `Answer` で返す。処理中に溜まった依頼は、最後の 1 つにだけ答える。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub available: bool,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// 答えに付けて返す番号。
    pub id: u64,
    /// ひらがなの読み。
    pub reading: String,
    /// 読みの直前にある文章。分からなければ空。
    #[serde(default)]
    pub context: String,
    /// 読み全体の、辞書の変換。コストの小さい順。答えは、この中から選ぶ。
    pub candidates: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub surface: String,
    pub cost: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub id: u64,
    /// 選んだ表記。選べなかった時は空で、`error` に理由が入る。
    #[serde(default)]
    pub surface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
