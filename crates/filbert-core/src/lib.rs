pub mod actions;
pub mod ai_privacy;
pub mod appsweep;
pub mod config;
pub mod engine;
pub mod fingerprint;
pub mod ipc;
pub mod metadata;
pub mod pattern;
pub mod store;
pub mod trash;
pub mod undo;

pub use config::{
    Action, AiProviderKind, AiSettings, AppSweepConfig, ArchiveFormat, CollisionPolicy, Condition,
    ConditionGroup, ConditionTarget, Config, FolderWatch, GeneralSettings, MatchMode, Operator,
    Rule, RuleOrigin, RuleScope, RuleTemplate, SizeUnit, AccentColor, ThemePreference, TimeUnit, TrashConfig,
};
pub use engine::{
    ConditionTrace, EvaluationResult, FileEvaluation, FolderPreview, FolderRunReport,
    RuleScopePreview, RuleTrace,
};
pub use fingerprint::{
    ai_cache_key, inspect_example_file, scrub_document_text,
    synthesize_draft_from_goal_and_examples, ClueKind, ExampleClue, ExampleInspection,
    ParseConfidence, RedactedExampleSummary, SmartMatchRequest, SmartMatchResponse,
    SynthesizedDraft,
};
pub use ipc::{DaemonStatus, IpcRequest, IpcResponse};
pub use metadata::{FileKind, FileMetadata, PdfInfo};
pub use store::{
    ActivityEntry, ActivityStatus, AiClassificationEntry, AppState, AppSweepSnapshot, StorePaths,
};
pub use trash::{TrashItem, TrashReport, TrashStats};
pub use undo::UndoRecord;
