//! 阅读标注的几何和编辑历史。存原页坐标，不存屏幕像素，缩放或换窗口都无需重算。
use crate::TextRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Highlight(Vec<TextRect>),
    Underline(Vec<TextRect>),
    Strikeout(Vec<TextRect>),
    Ink {
        strokes: Vec<Vec<(f64, f64)>>,
        width: f64,
    },
    Note {
        position: (f64, f64),
        text: String,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub id: u64,
    pub page: usize,
    pub color: Color,
    pub mark: Mark,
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
