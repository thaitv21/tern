//! Single request execution: delegates to the runner pipeline (scripts + send + tests).

pub use postman_runner::pipeline::{PipelineInput as ExecInput, PipelineOutput as ExecOutput, execute, resolve};
