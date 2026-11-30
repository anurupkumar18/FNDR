# Fixed owner control instrumentation

Apply this test-only patch with `git apply --unidiff-zero` to `a55ef7b2c5218277d10f82a3d564fe7a9c69be68`, then copy `pixel_owner_context_probe.rs` from this candidate beside `pixel_worker.rs`. This is the exact instrumented control used for the recorded run. It retains the original fixed 32768 context and changes no production decode logic.

```diff
diff --git a/src-tauri/src/inference/pixel_worker.rs b/src-tauri/src/inference/pixel_worker.rs
index a16848ad..549e9844 100644
--- a/src-tauri/src/inference/pixel_worker.rs
+++ b/src-tauri/src/inference/pixel_worker.rs
@@ -254,0 +255 @@ impl PixelWorker {
+                #[cfg(test)] context_owner_probe::created(context.n_ctx());
@@ -280,0 +282 @@ impl PixelWorker {
+                #[cfg(test)] context_owner_probe::dropped();
@@ -400,0 +403,2 @@ fn decode(
+    #[cfg(test)]
+    context_owner_probe::prompt(&formatted);
@@ -417,0 +422,10 @@ fn decode(
+    #[cfg(test)]
+    context_owner_probe::input(
+        chunks.total_tokens(),
+        chunks.total_positions(),
+        llama.n_ctx(),
+    );
+    #[cfg(test)]
+    context_owner_probe::boundary(3);
+    #[cfg(test)]
+    context_owner_probe::prefill_started();
@@ -644,0 +659,4 @@ mod tests {
+
+#[cfg(test)]
+#[path = "pixel_owner_context_probe.rs"]
+mod context_owner_probe;
```

Use a separate worktree and target the explicit ignored native test; never point its temporary models directory at a directory symlink to installed assets.
