//! 利用者がダウンロードして使う、言語モデルのファイル。アプリには同梱しない。

/// zenz-v3.2-small (Miwa-Keita、CC BY-SA 4.0) の、5 ビットに量子化した gguf。
pub const NAME: &str = "zenz-v3.2-small";
pub const FILE: &str = "zenz-v3.2-small.gguf";
pub const LICENSE: &str = "CC BY-SA 4.0";
pub const PAGE: &str = "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf";
/// 取得するたびに同じファイルになるように、リビジョンを固定する。
pub const URL: &str = "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/ef3e66e3665fe6a19598e6578e9b88a994b647fd/ggml-model-Q5_K_M.gguf";
pub const SHA256: &str = "29c223d4c23327b80fd13ebb5ab2555057a46317997d5da391584ffbef0db673";
pub const BYTES: u64 = 73_871_936;
