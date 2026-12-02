//! 変換の先頭の候補を言語モデルで選び直す補助プロセス (`kayoiji-zenz`) と、そのやり取り。
//!
//! 言語モデル (llama.cpp) は補助プロセスの側にだけリンクする。入力メソッドのプロセスには入れない。
//! 補助プロセスが落ちても、入力メソッドは辞書だけの変換で動き続ける。

pub mod chooser;
pub mod model;
pub mod protocol;
