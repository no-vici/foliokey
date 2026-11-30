use std::path::Path;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

use crate::util::{data_dir, database_path};

// `page_count` and `last_access` mirror the docs table for future UI/recent
// sorting; keep them rather than rewriting every query during a release.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct DocRecord {
    pub id: i64,
    pub path: String,
    pub checksum: String,
    pub title: String,
    pub page_count: i32,
    pub zoom: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub page_layout: String,
    pub last_access: i64,
}

#[derive(Clone, Debug)]
pub struct Mark {
    pub symbol: String,
    pub page: i32,
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

#[derive(Clone, Debug)]
pub struct Bookmark {
    pub id: i64,
    pub desc: String,
    pub page: i32,
    pub x: f32,
    pub y: f32,
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct Highlight {
    pub id: i64,
    pub kind: String,
    pub page: i32,
    pub text: String,
    /// page-local rectangles in PDF points: (x0, y0, x1, y1)
    pub rects: Vec<(f32, f32, f32, f32)>,
    pub created: i64,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open() -> Result<Self> {
        std::fs::create_dir_all(data_dir())?;
        Self::from_conn(Connection::open(database_path())?)
    }

    fn from_conn(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS documents (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                path        TEXT NOT NULL,
                checksum    TEXT NOT NULL UNIQUE,
                title       TEXT NOT NULL,
                page_count  INTEGER NOT NULL DEFAULT 0,
                zoom        REAL NOT NULL DEFAULT 1.0,
                offset_x    REAL NOT NULL DEFAULT 0.0,
                offset_y    REAL NOT NULL DEFAULT 0.0,
                page_layout TEXT NOT NULL DEFAULT 'single',
                last_access INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS marks (
                id       INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id   INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                symbol   TEXT NOT NULL,
                page     INTEGER NOT NULL,
                x        REAL NOT NULL,
                y        REAL NOT NULL,
                zoom     REAL NOT NULL,
                UNIQUE(doc_id, symbol)
            );

            CREATE TABLE IF NOT EXISTS bookmarks (
                id     INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                desc   TEXT NOT NULL,
                page   INTEGER NOT NULL,
                x      REAL NOT NULL,
                y      REAL NOT NULL,
                created INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS highlights (
                id     INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                kind   TEXT NOT NULL,
                page   INTEGER NOT NULL,
                text   TEXT NOT NULL,
                rects  TEXT NOT NULL,
                created INTEGER NOT NULL
            );
            ",
        )?;

        // Databases created before dual-page support need the new column.
        let columns = conn
            .prepare("PRAGMA table_info(documents)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !columns.iter().any(|name| name == "page_layout") {
            conn.execute(
                "ALTER TABLE documents ADD COLUMN page_layout TEXT NOT NULL DEFAULT 'single'",
                [],
            )?;
        }
        Ok(Self { conn })
    }

    fn now() -> i64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    pub fn upsert_document(
        &self,
        path: &Path,
        checksum: &str,
        title: &str,
        page_count: i32,
    ) -> Result<i64> {
        let path_s = path.to_string_lossy().to_string();
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM documents WHERE checksum = ?1",
                params![checksum],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            self.conn.execute(
                "UPDATE documents SET path=?2, title=?3, page_count=?4, last_access=?5 WHERE id=?1",
                params![id, path_s, title, page_count, Self::now()],
            )?;
            return Ok(id);
        }
        self.conn.execute(
            "INSERT INTO documents (path, checksum, title, page_count, last_access) VALUES (?1,?2,?3,?4,?5)",
            params![path_s, checksum, title, page_count, Self::now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Keep a document's identity when its file is rewritten (e.g. recompiled
    /// from LaTeX/ConTeXt), so marks and highlights survive an auto-reload.
    pub fn refresh_checksum(&self, path: &Path, checksum: &str) -> Result<()> {
        let path_s = path.to_string_lossy().to_string();
        self.conn.execute(
            "UPDATE documents SET checksum=?2 WHERE path=?1",
            params![path_s, checksum],
        )?;
        Ok(())
    }

    pub fn document_by_id(&self, id: i64) -> Result<Option<DocRecord>> {
        self.conn
            .query_row(
                "SELECT id,path,checksum,title,page_count,zoom,offset_x,offset_y,page_layout,last_access FROM documents WHERE id=?1",
                params![id],
                |r| Ok(DocRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    checksum: r.get(2)?,
                    title: r.get(3)?,
                    page_count: r.get(4)?,
                    zoom: r.get(5)?,
                    offset_x: r.get(6)?,
                    offset_y: r.get(7)?,
                    page_layout: r.get(8)?,
                    last_access: r.get(9)?,
                }),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<DocRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,path,checksum,title,page_count,zoom,offset_x,offset_y,page_layout,last_access FROM documents ORDER BY last_access DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(DocRecord {
                id: r.get(0)?,
                path: r.get(1)?,
                checksum: r.get(2)?,
                title: r.get(3)?,
                page_count: r.get(4)?,
                zoom: r.get(5)?,
                offset_x: r.get(6)?,
                offset_y: r.get(7)?,
                page_layout: r.get(8)?,
                last_access: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn save_position(
        &self,
        id: i64,
        zoom: f64,
        offset_x: f64,
        offset_y: f64,
        page_layout: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE documents SET zoom=?2, offset_x=?3, offset_y=?4, page_layout=?5, last_access=?6 WHERE id=?1",
            params![id, zoom, offset_x, offset_y, page_layout, Self::now()],
        )?;
        Ok(())
    }

    pub fn set_mark(
        &self,
        doc_id: i64,
        symbol: &str,
        page: i32,
        x: f32,
        y: f32,
        zoom: f32,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO marks (doc_id,symbol,page,x,y,zoom) VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(doc_id,symbol) DO UPDATE SET page=excluded.page, x=excluded.x, y=excluded.y, zoom=excluded.zoom",
            params![doc_id, symbol, page, x, y, zoom],
        )?;
        Ok(())
    }

    pub fn marks(&self, doc_id: i64) -> Result<Vec<Mark>> {
        let mut stmt = self
            .conn
            .prepare("SELECT symbol,page,x,y,zoom FROM marks WHERE doc_id=?1 ORDER BY symbol")?;
        let rows = stmt.query_map(params![doc_id], |r| {
            Ok(Mark {
                symbol: r.get(0)?,
                page: r.get(1)?,
                x: r.get(2)?,
                y: r.get(3)?,
                zoom: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn find_mark(&self, doc_id: i64, symbol: &str) -> Result<Option<Mark>> {
        self.conn
            .query_row(
                "SELECT symbol,page,x,y,zoom FROM marks WHERE doc_id=?1 AND symbol=?2",
                params![doc_id, symbol],
                |r| {
                    Ok(Mark {
                        symbol: r.get(0)?,
                        page: r.get(1)?,
                        x: r.get(2)?,
                        y: r.get(3)?,
                        zoom: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// All marks with their owning document, used by the global `gm` list.
    pub fn all_marks(&self) -> Result<Vec<(DocRecord, Mark)>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id,d.path,d.checksum,d.title,d.page_count,d.zoom,d.offset_x,d.offset_y,d.page_layout,d.last_access,
                    m.symbol,m.page,m.x,m.y,m.zoom
             FROM marks m JOIN documents d ON d.id=m.doc_id
             ORDER BY m.symbol, d.last_access DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                DocRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    checksum: r.get(2)?,
                    title: r.get(3)?,
                    page_count: r.get(4)?,
                    zoom: r.get(5)?,
                    offset_x: r.get(6)?,
                    offset_y: r.get(7)?,
                    page_layout: r.get(8)?,
                    last_access: r.get(9)?,
                },
                Mark {
                    symbol: r.get(10)?,
                    page: r.get(11)?,
                    x: r.get(12)?,
                    y: r.get(13)?,
                    zoom: r.get(14)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_mark(&self, doc_id: i64, symbol: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM marks WHERE doc_id=?1 AND symbol=?2",
            params![doc_id, symbol],
        )?;
        Ok(())
    }

    /// Re-insert a mark with its original values, used by undo.
    pub fn restore_mark(&self, doc_id: i64, mark: &Mark) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO marks (doc_id,symbol,page,x,y,zoom) VALUES (?1,?2,?3,?4,?5,?6)",
            params![doc_id, mark.symbol, mark.page, mark.x, mark.y, mark.zoom],
        )?;
        Ok(())
    }

    pub fn add_bookmark(&self, doc_id: i64, desc: &str, page: i32, x: f32, y: f32) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO bookmarks (doc_id,desc,page,x,y,created) VALUES (?1,?2,?3,?4,?5,?6)",
            params![doc_id, desc, page, x, y, Self::now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn bookmarks(&self, doc_id: i64) -> Result<Vec<Bookmark>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,desc,page,x,y,created FROM bookmarks WHERE doc_id=?1 ORDER BY page, y",
        )?;
        let rows = stmt.query_map(params![doc_id], |r| {
            Ok(Bookmark {
                id: r.get(0)?,
                desc: r.get(1)?,
                page: r.get(2)?,
                x: r.get(3)?,
                y: r.get(4)?,
                created: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn all_bookmarks(&self) -> Result<Vec<(DocRecord, Bookmark)>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id,d.path,d.checksum,d.title,d.page_count,d.zoom,d.offset_x,d.offset_y,d.page_layout,d.last_access,
                    b.id,b.desc,b.page,b.x,b.y,b.created
             FROM bookmarks b JOIN documents d ON d.id=b.doc_id
             ORDER BY d.last_access DESC, b.page, b.y",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                DocRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    checksum: r.get(2)?,
                    title: r.get(3)?,
                    page_count: r.get(4)?,
                    zoom: r.get(5)?,
                    offset_x: r.get(6)?,
                    offset_y: r.get(7)?,
                    page_layout: r.get(8)?,
                    last_access: r.get(9)?,
                },
                Bookmark {
                    id: r.get(10)?,
                    desc: r.get(11)?,
                    page: r.get(12)?,
                    x: r.get(13)?,
                    y: r.get(14)?,
                    created: r.get(15)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_bookmark(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM bookmarks WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn bookmark_by_id(&self, id: i64) -> Result<Option<Bookmark>> {
        self.conn
            .query_row(
                "SELECT id,desc,page,x,y,created FROM bookmarks WHERE id=?1",
                params![id],
                |r| {
                    Ok(Bookmark {
                        id: r.get(0)?,
                        desc: r.get(1)?,
                        page: r.get(2)?,
                        x: r.get(3)?,
                        y: r.get(4)?,
                        created: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Re-insert a bookmark with its original id, used by undo/redo.
    pub fn restore_bookmark(&self, doc_id: i64, b: &Bookmark) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO bookmarks (id,doc_id,desc,page,x,y,created) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![b.id, doc_id, b.desc, b.page, b.x, b.y, b.created],
        )?;
        Ok(())
    }

    pub fn add_highlight(
        &self,
        doc_id: i64,
        kind: &str,
        page: i32,
        text: &str,
        rects: &[(f32, f32, f32, f32)],
    ) -> Result<i64> {
        let json = serde_json::to_string(rects)?;
        self.conn.execute(
            "INSERT INTO highlights (doc_id,kind,page,text,rects,created) VALUES (?1,?2,?3,?4,?5,?6)",
            params![doc_id, kind, page, text, json, Self::now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn highlights(&self, doc_id: i64) -> Result<Vec<Highlight>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,kind,page,text,rects,created FROM highlights WHERE doc_id=?1 ORDER BY page, id",
        )?;
        let rows = stmt.query_map(params![doc_id], |r| {
            let json: String = r.get(4)?;
            let rects: Vec<(f32, f32, f32, f32)> = serde_json::from_str(&json).unwrap_or_default();
            Ok(Highlight {
                id: r.get(0)?,
                kind: r.get(1)?,
                page: r.get(2)?,
                text: r.get(3)?,
                rects,
                created: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn all_highlights(&self) -> Result<Vec<(DocRecord, Highlight)>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id,d.path,d.checksum,d.title,d.page_count,d.zoom,d.offset_x,d.offset_y,d.page_layout,d.last_access,
                    h.id,h.kind,h.page,h.text,h.rects,h.created
             FROM highlights h JOIN documents d ON d.id=h.doc_id
             ORDER BY d.last_access DESC, h.page, h.id",
        )?;
        let rows = stmt.query_map([], |r| {
            let json: String = r.get(14)?;
            let rects: Vec<(f32, f32, f32, f32)> = serde_json::from_str(&json).unwrap_or_default();
            Ok((
                DocRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    checksum: r.get(2)?,
                    title: r.get(3)?,
                    page_count: r.get(4)?,
                    zoom: r.get(5)?,
                    offset_x: r.get(6)?,
                    offset_y: r.get(7)?,
                    page_layout: r.get(8)?,
                    last_access: r.get(9)?,
                },
                Highlight {
                    id: r.get(10)?,
                    kind: r.get(11)?,
                    page: r.get(12)?,
                    text: r.get(13)?,
                    rects,
                    created: r.get(15)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_highlight(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM highlights WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn highlight_by_id(&self, id: i64) -> Result<Option<Highlight>> {
        self.conn
            .query_row(
                "SELECT id,kind,page,text,rects,created FROM highlights WHERE id=?1",
                params![id],
                |r| {
                    let json: String = r.get(4)?;
                    let rects: Vec<(f32, f32, f32, f32)> =
                        serde_json::from_str(&json).unwrap_or_default();
                    Ok(Highlight {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        page: r.get(2)?,
                        text: r.get(3)?,
                        rects,
                        created: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Re-insert a highlight with its original id, used by undo/redo.
    pub fn restore_highlight(&self, doc_id: i64, h: &Highlight) -> Result<()> {
        let json = serde_json::to_string(&h.rects)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO highlights (id,doc_id,kind,page,text,rects,created) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![h.id, doc_id, h.kind, h.page, h.text, json, h.created],
        )?;
        Ok(())
    }

    /// Used by global marks: find the document containing an uppercase symbol.
    pub fn find_doc_with_mark(&self, symbol: &str) -> Result<Option<(i64, Mark)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT doc_id,symbol,page,x,y,zoom FROM marks WHERE symbol=?1 LIMIT 1")?;
        let row = stmt
            .query_row(params![symbol], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    Mark {
                        symbol: r.get(1)?,
                        page: r.get(2)?,
                        x: r.get(3)?,
                        y: r.get(4)?,
                        zoom: r.get(5)?,
                    },
                ))
            })
            .optional()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_memory() -> Db {
        Db::from_conn(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn delete_bookmark_removes_only_requested_id() {
        let db = in_memory();
        let doc = db
            .upsert_document(Path::new("/tmp/a.pdf"), "sum-a", "a", 10)
            .unwrap();
        let first = db.add_bookmark(doc, "first", 1, 10.0, 20.0).unwrap();
        let second = db.add_bookmark(doc, "second", 2, 30.0, 40.0).unwrap();

        db.delete_bookmark(first).unwrap();

        assert!(db.bookmark_by_id(first).unwrap().is_none());
        assert_eq!(db.bookmark_by_id(second).unwrap().unwrap().desc, "second");
        let remaining = db.bookmarks(doc).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second);
    }
}
