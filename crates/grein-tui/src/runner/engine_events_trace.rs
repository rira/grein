use crate::app::App;
use crate::engine_port::ExecutionSpan;

pub(super) fn on_thread_deleted(app: &mut App, thread_id: &str) {
    if app
        .interaction
        .trace_inspector
        .as_ref()
        .is_some_and(|t| t.thread_id == thread_id)
    {
        app.reset_trace_inspector_state();
    }
}

pub(super) fn on_execution_span_updated(app: &mut App, thread_id: &str, span: ExecutionSpan) {
    app.apply_execution_span_updated(thread_id, span);
}
