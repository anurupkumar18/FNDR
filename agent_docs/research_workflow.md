# FNDR inference experiments

Inference speed and retrieval quality need separate measurements. The active MiniLM model, tokenizer, prompts, truncation, dimensions and table define the existing vector space.

## Fixed evaluation

- Use only committed synthetic personas and disposable QA profiles. Never seed the owner's profile.
- Establish the current-tree retrieval baseline with `make qa-retrieval-check PERSONA=knowledge-worker` before editing production code. Preserve the baseline report outside the next run's output directory.
- Compare candidates with that baseline, including per-query ranks, MRR, positive strong-match decisions and negative decisions. The default gate alone permits MRR changes and is insufficient for a semantics-preserving optimization.
- Use `cargo run --example embedding_padding_benchmark -- <model-dir> <report.json> 3` for paired real-MiniLM service timing and vector parity. This bypasses application caches and uses an alternating order after warmup. It is not an end-to-end application benchmark.
- Validate retained candidates on `office-pm` and `software-engineer` through the existing retrieval gate. Do not edit fixtures, references or thresholds to accept a candidate.

## Keep or discard

Adapted from [Karpathy's autoresearch](https://github.com/karpathy/autoresearch/blob/master/program.md): baseline first, one hypothesis per candidate, record every result, retain useful measured improvements, discard changes without a clear benefit. This is an inference/retrieval experiment, not nanochat training or an embedding-model migration.

Record the source revision, model and tokenizer hashes, host, measurement scope, quality metrics and keep/discard reason. Prefer removing work over changing model behavior. Padding removal requires numerical-parity evidence before treating existing vectors as compatible; changing real token content or model contracts still requires explicit reindex planning.

Run Rust builds serially with `CARGO_BUILD_JOBS=2`. Use an isolated worktree for experiments and leave other sessions' changes intact. Do not infer GPU generation speed or native frame latency from a CPU embedding benchmark.

Assumption: the fixed synthetic cases are a regression guard, not proof of usefulness on every owner's vault.
