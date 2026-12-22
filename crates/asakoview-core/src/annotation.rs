//! 阅读标注的几何和编辑历史。存原页坐标，不存屏幕像素，缩放或换窗口都无需重算。
use crate::TextRect;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    Amber,
    Sage,
    Sky,
    Rose,
}
impl Color {
    /// 标注使用设计系统的 sRGB 顺序；与 PDF 光栅输出的 BGRA 不同。
    pub fn rgba(self) -> ([u8; 3], f32) {
        match self {
            Self::Amber => ([245, 200, 76], 0.36),
            Self::Sage => ([116, 198, 138], 0.34),
            Self::Sky => ([104, 178, 232], 0.34),
            Self::Rose => ([235, 134, 146], 0.34),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Mark {
    Highlight(Vec<TextRect>),
    Underline(Vec<TextRect>),
    Strikeout(Vec<TextRect>),
    /// 采样点为未应用用户旋转的显示页比例 [0,1]²；笔宽使用原页点值。
    Ink {
        strokes: Vec<Vec<(f64, f64)>>,
        width: f64,
    },
    Note {
        position: (f64, f64),
        text: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub page: usize,
    pub color: Color,
    pub mark: Mark,
}

/// 标注与原文件解耦。摘录仅为侧栏预览；标注坐标永远以 PDF 原始页为准。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalMark {
    pub annotation: Annotation,
    pub excerpt: String,
}
#[derive(Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notebook {
    /// 旧版只有 books：没有同步记录的非空标注均视为待写回。
    #[serde(default)]
    pub layers: std::collections::BTreeMap<PathBuf, NativeLayer>,
    pub books: std::collections::BTreeMap<PathBuf, Vec<LocalMark>>,
}
/// 归属按本地笔记本区分。另存的 PDF 在没有本地笔记的设备上仍显示原生对象，
/// 在副本上继续批注也不会误删上一个笔记本写入的标注。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeLayer {
    pub key: String,
    pub pages: std::collections::BTreeSet<usize>,
    pub dirty: bool,
}
impl Default for NativeLayer {
    fn default() -> Self {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            key: format!("{:x}-{:x}", time.as_nanos(), std::process::id()),
            pages: Default::default(),
            dirty: true,
        }
    }
}
impl NativeLayer {
    pub fn prefix(&self) -> String {
        format!("AsakoView:{}:", self.key)
    }
}
impl Notebook {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        crate::config::atomic_toml(self, path)
    }
}

/// 只记录本次操作改变的标注。新增时 before=None，删除时 after=None。
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub before: Option<Annotation>,
    pub after: Option<Annotation>,
}

/// 每个文档一个历史栈。undo/redo 返回要应用的编辑，调用方按 id 覆盖或删除，
/// 避免拖动画笔时每一步都复制整本书。
#[derive(Default, Debug)]
pub struct UndoRedoStack {
    past: Vec<Edit>,
    future: Vec<Edit>,
}
impl UndoRedoStack {
    pub fn record(&mut self, edit: Edit) {
        if edit.before == edit.after {
            return;
        }
        self.past.push(edit);
        self.future.clear();
    }
    pub fn undo(&mut self) -> Option<Edit> {
        let edit = self.past.pop()?;
        let reverse = Edit {
            before: edit.after.clone(),
            after: edit.before.clone(),
        };
        self.future.push(edit);
        Some(reverse)
    }
    pub fn redo(&mut self) -> Option<Edit> {
        let edit = self.future.pop()?;
        self.past.push(edit.clone());
        Some(edit)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_marks_round_trip() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("annotations.toml");
        let mut notes = Notebook::default();
        let b = TextRect {
            x: 2.,
            y: 3.,
            width: 4.,
            height: 5.,
        };
        for (id, mark) in [
            Mark::Highlight(vec![b]),
            Mark::Underline(vec![b]),
            Mark::Ink {
                strokes: vec![vec![(0.2, 0.3), (0.5, 0.65)]],
                width: 2.,
            },
            Mark::Note {
                position: (3., 5.),
                text: "备注".into(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            notes
                .books
                .entry(PathBuf::from(r"E:\学习\书.pdf"))
                .or_default()
                .push(LocalMark {
                    annotation: Annotation {
                        id: id as u64,
                        page: 2,
                        color: Color::Amber,
                        mark,
                    },
                    excerpt: "戏剧".into(),
                });
        }
        notes.save(&path)?;
        assert_eq!(notes, Notebook::load(&path)?);
        Ok(())
    }
    #[test]
    fn new_branch_invalidates_redo() {
        let a = Annotation {
            id: 1,
            page: 0,
            color: Color::Sky,
            mark: Mark::Note {
                position: (2., 3.),
                text: "页边".into(),
            },
        };
        let add = Edit {
            before: None,
            after: Some(a.clone()),
        };
        let delete = Edit {
            before: Some(a),
            after: None,
        };
        let mut s = UndoRedoStack::default();
        assert_eq!(s.undo(), None);
        s.record(add.clone());
        assert_eq!(s.undo(), Some(delete.clone()));
        assert_eq!(s.redo(), Some(add.clone()));
        s.record(delete);
        assert_eq!(s.undo(), Some(add));
        s.record(Edit {
            before: None,
            after: Some(Annotation {
                id: 2,
                page: 0,
                color: Color::Amber,
                mark: Mark::Underline(vec![]),
            }),
        });
        assert_eq!(s.redo(), None);
    }
}
