//! エディターの内容の控え (履歴)。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// 残しておく控えの数。超えたら古いものから消す。
const KEEP: usize = 100;
/// 履歴の一覧に出す、先頭の文字数。
const PREVIEW_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub id: String,
    /// 最後に書き込んだ時刻 (UNIX 時間のミリ秒)。
    pub modified_ms: u64,
    pub preview: String,
}

/// エディターの内容の控え。開くたびに新しい控えを作り、書き換えるたびに上書きする。
pub struct Backups {
    dir: PathBuf,
}

impl Backups {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// 新しい控えの ID。時刻から作るので、名前の順が作った順になる。
    pub fn new_id() -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        format!("{millis:015}")
    }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        // ID はファイル名になる。画面から届く値なので、ディレクトリの外を指せないようにする。
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("invalid backup id: {id}")));
        }
        Ok(self.dir.join(format!("{id}.md")))
    }

    /// 控えを書く。空の内容は控えにしない (書いてあった控えは消す)。
    pub fn save(&self, id: &str, text: &str) -> io::Result<()> {
        let path = self.path(id)?;
        if text.trim().is_empty() {
            return match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        fs::create_dir_all(&self.dir)?;
        // 書き込みの途中で落ちても、前の控えが残るようにする。
        let temporary = path.with_extension("md.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, &path)?;
        self.prune()
    }

    pub fn load(&self, id: &str) -> io::Result<String> {
        fs::read_to_string(self.path(id)?)
    }

    /// 新しい順の控え。
    pub fn list(&self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for (id, path) in self.files()? {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let modified_ms = fs::metadata(&path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |elapsed| elapsed.as_millis() as u64);
            let preview = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(PREVIEW_CHARS).collect();
            entries.push(Entry {
                id,
                modified_ms,
                preview,
            });
        }
        entries.reverse();
        Ok(entries)
    }

    /// 控えの ID とパスを、古い順に返す。
    fn files(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let read = match fs::read_dir(&self.dir) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut files: Vec<(String, PathBuf)> = read
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter_map(|path| {
                let id = backup_id(&path)?;
                Some((id, path))
            })
            .collect();
        files.sort();
        Ok(files)
    }

    fn prune(&self) -> io::Result<()> {
        let files = self.files()?;
        for (_, path) in files.iter().take(files.len().saturating_sub(KEEP)) {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

fn backup_id(path: &Path) -> Option<String> {
    if path.extension()? != "md" {
        return None;
    }
    let id = path.file_stem()?.to_str()?;
    id.chars().all(|c| c.is_ascii_digit()).then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backups(name: &str) -> Backups {
        let dir = std::env::temp_dir().join(format!("kayoiji-textpad-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Backups::new(dir)
    }

    #[test]
    fn saved_text_is_listed_newest_first_and_loads_back() {
        // Arrange
        let backups = backups("list");

        // Act
        backups.save("000000000000001", "古い\n文章").expect("saved");
        backups.save("000000000000002", "新しい文章").expect("saved");
        backups.save("000000000000001", "古い\n文章を直した").expect("saved");

        // Assert
        let entries = backups.list().expect("listed");
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["000000000000002", "000000000000001"]);
        assert_eq!(entries[1].preview, "古い 文章を直した");
        assert_eq!(backups.load("000000000000001").expect("loaded"), "古い\n文章を直した");
    }

    #[test]
    fn empty_text_removes_the_backup() {
        let backups = backups("empty");
        backups.save("000000000000001", "文章").expect("saved");

        backups.save("000000000000001", "  \n").expect("saved");

        assert!(backups.list().expect("listed").is_empty());
    }

    #[test]
    fn an_id_that_is_not_a_number_is_rejected() {
        let backups = backups("id");
        assert!(backups.save("../settings", "文章").is_err());
        assert!(backups.load("").is_err());
    }

    #[test]
    fn only_the_newest_backups_are_kept() {
        let backups = backups("prune");
        for index in 0..KEEP + 2 {
            backups.save(&format!("{index:015}"), "文章").expect("saved");
        }

        let entries = backups.list().expect("listed");

        assert_eq!(entries.len(), KEEP);
        assert_eq!(entries.last().expect("oldest").id, format!("{:015}", 2));
    }
}
