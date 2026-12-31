# What Kayoiji can do

Kayoiji is a Japanese input method for macOS (Apple Silicon) and Windows, made for writing technical Japanese with
English words in it. The kana key switches to Japanese input and the eisu key to direct input. This page shows what
you can do with it.

- [Type English words without switching](#type-english-words-without-switching)
- [Mark where a phrase ends with the kana key](#mark-where-a-phrase-ends-with-the-kana-key)
- [Retype only one phrase](#retype-only-one-phrase)
- [Get back a cancelled input, or turn the last one back into kana](#get-back-a-cancelled-input-or-turn-the-last-one-back-into-kana)
- [Small typing mistakes are fixed](#small-typing-mistakes-are-fixed)
- [Write a long text in the text pad](#write-a-long-text-in-the-text-pad)
- [Ask an AI about your text beside the editor](#ask-an-ai-about-your-text-beside-the-editor)
- [Pick a kanji by another reading](#pick-a-kanji-by-another-reading)
- [Emoji from the reading, and an emoji search](#emoji-from-the-reading-and-an-emoji-search)
- [Dates, times and timestamps](#dates-times-and-timestamps)
- [Learns a word you split and joined](#learns-a-word-you-split-and-joined)
- [Register your own words](#register-your-own-words)
- [Let a language model choose the first candidate](#let-a-language-model-choose-the-first-candidate)

## Type English words without switching

Where the letters cannot be read as romaji, Kayoiji reads them as an English word. You keep typing in Japanese input:

```
tangowogoogledekensakusuru    →  単語を google で検索する
serverwosaikidousuru          →  server を再起動する
gitstatuswojikkousuru         →  git status を実行する
```

The words come from an English word list (three letters or more), with a space before and after them. The candidates
also have `Google` and `GOOGLE`. A word that can be read as romaji (`api` is あぴ) is converted as Japanese, with `api`,
`Api`, and `API` at the end of its candidates: press ↑ to reach them. To get it without choosing, type it in
capitals and end it with the kana key: `API<kana>wo` gives `APIを`.

The setting "leave Japanese input when you start typing English" (off by default) switches to direct input when you
type a capital letter, a space, or a symbol such as `@` while nothing is being typed.

## Mark where a phrase ends with the kana key

While you type kana, the kana key puts a phrase break at that point, and the conversion keeps it:

```
kurumadematu               →  車で待つ
kuru<kana>made<kana>matu   →  来るまで待つ
```

After a break, the candidate window shows the conversion so far, phrase by phrase. If it is what you want, press Enter
(or just click somewhere else): the text goes in as shown, without pressing Space first. A pause of one second in your
typing is also used as a hint for a break (you can turn this off); after a pause alone, Enter still enters the kana.

If one phrase in that window is wrong, click it (on macOS) and type just that phrase again. Enter or Tab puts it back in
its place and shows the conversion again; Esc leaves it as it was.

## Retype only one phrase

During a conversion, the kana key lets you type the selected phrase again. The other phrases stay on the screen:

```
kaiginogijirokuwotukuttebuchouniokuru<Space>  →  会議の議事録を作って部長に送る
(move to 作って) <kana> sakuseisite<Space>     →  会議の議事録を作成して部長に送る
```

## Get back a cancelled input, or turn the last one back into kana

Press the kana key twice while nothing is being typed, and the Kayoiji menu opens in the candidate window.

- **Say a cancelled input again.** For the last three inputs you cancelled with Esc, it offers conversions with wider
  typing-mistake fixes. `kantannninyuuryokudekiruyounisuuuru<Esc>`, then kana twice, offers 簡単に入力できるようにする.
- **Turn the last input back into kana.** The last input you entered comes back as kana, so you can convert it again
  with Space without typing it again. The text already entered is not deleted.

## Small typing mistakes are fixed

When converting, Kayoiji also tries the reading with common typing mistakes fixed, and uses it only when it is a much
more natural word: a doubled っ (`やっっぱり` → やっぱり), too many vowels (`koooori` → 氷), and one stray letter between
kana (`ひらqがな` → ひらがな).

## Write a long text in the text pad

![The text pad: an editor window with a Japanese note in Markdown](images/textpad.png)

Press Cmd+Space while typing (you can choose another key), and an editor opens just below the text you are typing. Write
there, then press Cmd+Enter to put the whole text into the app you came from. This is useful in chat boxes where Enter
sends the message. Esc closes it without sending.

- The text being typed moves into the editor as it is, still unconverted.
- The editor has Markdown highlighting. Dropping a file puts its full path in the text (`[@/Users/me/memo.md]`).
- Every change is saved as a backup (the newest 100). Texts you sent or closed can be opened again from the history.

The text pad is in the macOS version only, and opens only while Kayoiji is the selected input source.

## Ask an AI about your text beside the editor

![The text pad with the chat open on the right: Claude Code has rewritten the draft in the polite form](images/textpad-chat.png)

Cmd+L (or Chat in the title bar) opens a chat on the right of the editor. You can ask Claude Code, Codex or `fm` (the
model on the Mac, in macOS 27 and later) about what you are writing. Each message sends the current editor text and
selection with it; you can turn this off, add pasted text, or add files. Code blocks in the answer have buttons to
copy, insert at the cursor, or replace the whole text. Nothing in the editor changes on its own, and Cmd+Z undoes an
insert.

Claude Code and Codex are the CLIs you already installed and signed in to. With the default settings, Claude Code runs
in a sandbox that can read the backups and the dropped files but not change them. Codex runs no commands by default, so
it gets only the editor text and pasted text, not the backups or the dropped files. With Claude Code or Codex, the
editor text goes to that service when you send a message.

## Fix a typo in the middle

While typing kana, ← and → move the caret inside the text that is not converted yet. Type, delete or put a phrase
boundary there; the kana and the boundaries around it stay as they were. Space still converts the whole text.

## Pick a kanji by another reading

During a conversion, `/` narrows the candidates of the selected phrase by another reading. To write 多指 for たし,
split it into た and し, then press `/` on し and type ゆび: only the candidates with the kanji of ゆび (指) are left.
This also gives a kanji that the dictionary does not have for that reading.

## Emoji from the reading, and an emoji search

The candidates have emoji for the word, after the words and kana: ねこ → 猫 / ねこ / ネコ / 🐱 / 🐈. Converting えもじ
offers 絵文字を探す, which opens an emoji search: type a word in romaji or in English (`cat`), or go through the
categories, and press Tab for skin tones.

## Dates, times and timestamps

Readings like きょう, あした, こんげつ, いま and たいむすたんぷ give dates and times in several forms:
`2026-11-25`, `2026/11/25`, `2026年11月25日`, `09:05`, `2026-11-25T09:05:07+09:00` and the UNIX time. Arrows, box
lines, kaomoji and circled numbers (① for `1`) are in the candidates too.

## Learns a word you split and joined

Kayoiji remembers the candidate you choose for each phrase. When you change where phrases break (Shift+← / Shift+→)
and enter the result, it learns the range as one word: split かよいじ into かよい and じ, choose 通い and 路, and next
time かよいじ becomes 通い路, also with a particle after it. Choosing another candidate for the same reading forgets it.

Learned candidates have a small dot in the candidate window. If Kayoiji learned something by mistake, select it during a
conversion and press Ctrl+Delete: only that candidate is forgotten, and the conversion goes on. The settings window
(macOS) has a button that forgets everything.

To keep names or one-off spellings out, turn off "変換を学習する" (learn conversions) in the input menu or the settings
window. While it is off, nothing is learned or forgotten on its own, and what Kayoiji already learned still comes first.

## Finish a word before you type all of it

After two kana, the candidate window lists up to three words whose reading starts with what you typed: the words you
registered, then the words Kayoiji learned when you changed phrase breaks, then the candidates you chose before. Press
Tab to pick one (Tab again for the next, Shift+Tab for the previous) and Enter to enter it, or Esc to go back to the kana.

Until you press Tab, Space, Enter and the letter keys work as if the list were not there. Nothing is predicted from the
dictionary or a language model, so words you never used do not appear. You can turn the list off with the setting
「入力中に候補を出す」 (show candidates while typing).

## Register your own words

Add product names, in-house terms and abbreviations that the dictionary does not have. On macOS, choose 「単語登録…」 in
the input menu to add, edit, remove, import and export words. In the text pad, the 「単語登録」 button opens the same window
with the selected text filled in.

The words are kept in `user_dictionary.tsv` in the Kayoiji data folder, which you can also edit yourself (on Windows there
is no window for it): one word per line, with the reading, the word, the part of speech and a comment separated by tabs.
It is the format that the dictionary tools of Google Japanese Input and Mozc export, so an exported file works as it is.

```
かよいじ	Kayoiji	固有名詞
でぷろい	deploy	名詞サ変
```

Registered words are converted alone, with a particle after them and in the middle of a sentence. Kayoiji reads the file
again when it changes. Forgetting what Kayoiji learned does not remove them, and the language model does not replace them.

## Let a language model choose the first candidate

With the setting "choose the first candidate with a language model" (off by default, macOS only), a small language
model ([zenz](https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf)) picks the conversion that fits the sentence:

```
かれはきかんにしょぞくしている   dictionary only: 彼は期間に所属している   with the model: 彼は機関に所属している
こうえんでこうえんをきく         dictionary only: 公園で公園を聞く         with the model: 公演で公演を聴く
```

The model (74 MB) is downloaded from the settings window only when you press Download. It runs on the Mac, and what
you type is not sent anywhere. It can sometimes break up a rare word that the dictionary has as one word.
