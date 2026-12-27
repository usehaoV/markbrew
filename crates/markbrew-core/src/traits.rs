use crate::error::CoreError;
use crate::ir::{Chunk, Document, PipelineReport};
use crate::limits::Limits;

/// 格式解析器契约：将原始字节流离线解析为统一 `Document` IR。
pub trait FormatParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError>;
}

/// 文档净化／变换 Pass 契约：在 IR 上就地应用转换并将统计记入 `PipelineReport`。
pub trait TransformPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport);
}

/// 输出渲染器契约：将 `Document` IR（及可选切块）渲染为目标格式字符串。
pub trait Emitter {
    fn emit(
        &self,
        doc: &Document,
        chunks: Option<&[Chunk]>,
        report: &PipelineReport,
    ) -> Result<String, CoreError>;
}
