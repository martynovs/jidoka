# Verify a model in Jidoka

Run the relevant blocks in one Bash process from the Jidoka root. The example uses `merge`; for another model, use its `quint.json` and the job name under `[jobs.…]` in its `.wrq.toml`. The commands use Jidoka’s files and the `quint` and `wrq` CLIs, not the wrq source tree.

## Typecheck, simulate, and exercise a deterministic scenario

```bash
set -euo pipefail
model=merge
cfg="specs/$model/quint.json"
scratch="tmp/model-audit/$model"
mkdir -p "$scratch/work"
export TMPDIR="$PWD/$scratch/work"

spec="specs/$model/$(jq -er '.spec' "$cfg")"
steps=$(jq -er '.max_steps' "$cfg")
samples=$(jq -er '.samples' "$cfg")
invariants=$(jq -er '.invariants[]' "$cfg")
checks=()
while IFS= read -r invariant; do checks+=("$invariant"); done <<<"$invariants"

quint typecheck "$spec" 2>&1 | tee "$scratch/typecheck.log"
quint run "$spec" --max-steps "$steps" --max-samples "$samples" \
  --invariants "${checks[@]}" 2>&1 | tee "$scratch/simulation.log"
```

When `quint.json` names a scenario file, run the relevant named scenario and confirm the output lists it as passing:

```bash
scenarios="specs/$model/$(jq -er '.scenarios' "$cfg")"
quint test "$scenarios" --match '^lateReceiptCannotOverwriteSuccessorWaitTest$' \
  2>&1 | tee "$scratch/scenario.log"
```

For a witness defined as `Never…`, run `quint run` with that single invariant instead of the registered list. Reachability is established by its `[violation]` and the triggering trace, not just a nonzero exit. For simulation failures, use the emitted seed and backend to reproduce the trace; save it under the audit directory with `--out-itf` if needed. Keep scratch variants of a scenario and its imported model together.

## Exhaust the registered model on wrq

```bash
job=merge
registration="specs/$model/.wrq.toml"
entry=$(awk -v section="[jobs.$job]" '
  /^\[/ { selected = ($0 == section) }
  selected && /^(model|invariants) = / { print }
' "$registration")
registered_model=$(sed -n 's/^model = "\(.*\)"$/\1/p' <<<"$entry")
registered_invariants=$(sed -n 's/^invariants = \[\(.*\)\]$/\1/p' <<<"$entry" | tr -d '" ' | tr ',' '\n' | sort)
if [[ "$registered_model" != "$(jq -er '.spec' "$cfg")" || "$registered_invariants" != "$(sort <<<"$invariants")" ]]; then
  printf 'The model and invariants must agree in %s and %s\n' "$cfg" "$registration" >&2
  exit 1
fi

job_id=$(wrq submit --no-cache -f "$registration" "$job")
printf '%s\n' "$job_id" >"$scratch/job-id"
wrq wait --replay "$job_id" 2>&1 | tee "$scratch/exhaustive.log"
```

Keep the job ID and verdict. wrq uses the submitted files, including uncommitted changes; record their state before tying a result to a commit. For an unexpected result, use `wrq wait --summary --json "$job_id"` or, if a counterexample was retained, `wrq tla trace "$job_id" --json`. A pause at the cap is incomplete and stops the script. In a new Bash process, recover the ID with `job_id=$(<tmp/model-audit/merge/job-id)`, resume with `wrq tla resume "$job_id" --size medium` (choose the next size), then run `wrq wait --replay "$job_id"` for the verdict. If abandoning a paused job or interrupting a wait without resuming, cancel the job with `wrq cancel "$job_id"`.

## Replay Rust or reproduce an implementation candidate

When a model registers a Rust replay, select the ignored test alone by forwarding nextest arguments to Jidoka’s `test` job:

```bash
crate=$(jq -r '.crate // empty' "$cfg")
replay=$(jq -r '.replay // empty' "$cfg")
if [[ -z "$crate" && -z "$replay" ]]; then
  printf 'No Rust replay registered in %s\n' "$cfg"
elif [[ -z "$crate" || -z "$replay" ]]; then
  printf 'A Rust replay needs both crate and replay in %s\n' "$cfg" >&2
  exit 1
else
  wrq run test --no-cache -- "package($crate) & binary($replay)" \
    --profile itest --run-ignored only --no-tests=fail 2>&1 | tee "$scratch/replay.log"
fi
```

For an ordinary implementation test, use `just ci test '<nextest filterset>'` with the owning package and test. Read the replay assertions to see what the test actually compares. For a change that needs the full model pipeline, `just ci quint` checks the registered simulations, witnesses, mutants, and replays; `just quint-wrq` submits all registered models for exhaustive checking. Run Rust checks on wrq, not locally.
