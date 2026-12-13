//! Single request execution: delegates to the runner pipeline (scripts + send + tests).

pub use tern_runner::pipeline::{PipelineInput as ExecInput, PipelineOutput as ExecOutput, execute, resolve};
