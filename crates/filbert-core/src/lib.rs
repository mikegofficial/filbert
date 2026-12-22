pub mod actions;
pub mod ai_privacy;
pub mod appsweep;
pub mod config;
pub mod engine;
pub mod ipc;
pub mod metadata;
pub mod pattern;
pub mod store;
pub mod trash;
pub mod undo;

pub use config::{
    Action, AiProviderKind, AiSettings, AppSweepConfig, ArchiveFormat, CollisionPolicy, Condition,
    ConditionGroup, ConditionTarget, Config, FolderWatch, GeneralSettings, MatchMode, Operator,
    Rule, RuleOrigin, RuleTemplate, SizeUnit, TimeUnit, TrashConfig,
};
pub use engine::{
    ConditionTrace, EvaluationResult, FileEvaluation, FolderPreview, FolderRunReport, RuleTrace,
};
pub use ipc::{DaemonStatus, IpcRequest, IpcResponse};
pub use metadata::{FileKind, FileMetadata};
pub use store::{ActivityEntry, ActivityStatus, AppSweepSnapshot, AppState, StorePaths};
pub use trash::{TrashItem, TrashReport, TrashStats};
pub use undo::UndoRecord;
