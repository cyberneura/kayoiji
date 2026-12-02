# Third-Party Notices

Kayoiji は、以下の第三者のデータとコードを使う。

## Mozc

- 用途: かな漢字変換の辞書 (`dictionary_oss` の辞書と連接コスト行列)、記号 (`symbol/symbol.tsv`)、
  顔文字 (`emoticon/emoticon.tsv`)、ローマ字テーブル (`crates/kayoiji-core/data/romaji-hiragana.tsv`)
- 入手元: https://github.com/google/mozc (commit `ebe10d6c8bad69637e13ba26c4ef22989cd88767`)
- 辞書はリポジトリには含めず、`scripts/fetch-data.sh` で取得して、ビルドしたものをアプリに同梱する

```
Copyright 2010-2018, Google Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
    * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

Mozc の OSS 辞書は IPAdic (mecab-ipadic-2.7.0-20070801) と沖縄辞書を含む。それぞれのライセンスは、
Mozc の `src/data/dictionary_oss/README.txt` にある (取得後は `data/raw/mozc/README.txt`)。
アプリを配布する時は、その全文を同梱すること。

## emoji-explorer の絵文字のデータ

- 用途: 絵文字の一覧 (`emoji.ja.json`) と、キーワードから絵文字を引く索引 (`search-index.json`)
- 入手元: https://emoji.ytyng.com/ (emoji-explorer)
- リポジトリには含めず、`scripts/fetch-data.sh` で取得して、ビルドしたものをアプリに同梱する
- 絵文字の名前とキーワードの一部は、Unicode CLDR の annotations から作られている。CLDR のデータの
  ライセンスは次のとおり

```
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2026 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

## wikipedia-word-frequency

- 用途: 英単語の出現頻度 (`enwiki-2023-04-13.txt`)
- 入手元: https://github.com/IlyaSemenov/wikipedia-word-frequency
  (commit `d11c4fab211156e96ab5943850dd6f98604707fb`)
- リポジトリには含めず、`scripts/fetch-data.sh` で取得して、ビルドしたものをアプリに同梱する
- ライセンス: MIT (Copyright (c) 2015 Ilya Semenov)。全文は取得後の `data/raw/english/LICENSE` にある

## Beckwell のチャットのエンジン

- 用途: テキストパッドのチャット。Claude Code の stream-json、Codex の app-server、fm の解釈、
  Markdown の表示、コードのコピー。子プロセスの中継 (`textpad/src-tauri/src/agent.rs`) も、Beckwell を元にしている
- 入手元: https://github.com/cyberneura/beckwell-ai-chat を git submodule (`vendor/beckwell-ai-chat`) で取り込む
- ライセンス: MIT

```
Copyright (c) 2025 ytyng
Copyright (c) 2026 Cyberneura

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## zenz (言語モデル)

- 用途: 変換の先頭の候補を選び直す (macOS 版で、設定で有効にした時)
- 入手元: https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf
  (revision `ef3e66e3665fe6a19598e6578e9b88a994b647fd` の `ggml-model-Q5_K_M.gguf`)
- アプリには同梱しない。利用者が設定画面でダウンロードを頼んだ時に、上の入手元から利用者の Mac に取得する
- ライセンス: CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/)。作者は Miwa-Keita

## llama.cpp

- 用途: 言語モデルの計算。補助プロセス `kayoiji-zenz` に入れて、macOS 版のアプリに同梱する
- 入手元: https://github.com/ggml-org/llama.cpp (Rust のクレート `llama-cpp-sys-2` に入っているソース)
- ライセンス: MIT。全文は `THIRD-PARTY-NOTICES.txt` の補助プロセスの節にある
