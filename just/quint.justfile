# The Quint models under `specs/`: the simulator here, the whole state space on wrq.

# A model typechecks, its invariants hold, each witness is reached, and each mutant (a knob turned off) breaks the invariant it names.
# Replaying a model against the code comes with the first crate that holds the code.
# Check every model under `specs/` on Quint's simulator (outside the gate: it needs the `quint` CLI).
[no-exit-message]
quint:
    @just/scripts/quiet.sh quint {{ just_executable() }} quint-run

[private]
quint-run:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p tmp/quint
    shopt -s nullglob
    models=(specs/*/quint.json)
    [ "${#models[@]}" -gt 0 ] || { echo "no specs/*/quint.json: nothing to check" >&2; exit 1; }
    # A phase names itself before it starts and its time after it ends, so a slow run does not look like a hang (`just/scripts/quiet.sh` shows these).
    phase() {
        local label="$1" began="$SECONDS" status=0
        shift
        echo "[progress] $name: $label: started"
        "$@" || status=$?
        echo "[progress] $name: $label: $([ "$status" -eq 0 ] && echo done || echo FAILED) in $((SECONDS - began))s"
        return "$status"
    }
    check_types() { quint typecheck "$1" >/dev/null; }
    run_replay() { cargo nextest run -p "$1" --profile itest --run-ignored only --no-tests=fail -E "binary($2)" >"tmp/quint/$name-replay.log" 2>&1; }
    for cfg in "${models[@]}"; do
        dir="$(dirname "$cfg")"; name="$(basename "$dir")"
        spec="$dir/$(jq -er '.spec' "$cfg")"
        steps="$(jq -er '.max_steps' "$cfg")"; samples="$(jq -er '.samples' "$cfg")"
        phase typecheck check_types "$spec" || { echo "model $name: typecheck failed" >&2; exit 1; }
        # jq -e fails on a missing key and on an empty list, so a misspelt or empty list stops the recipe.
        invariants="$(jq -er '.invariants[]' "$cfg")"
        witnesses="$(jq -er '.witnesses[]' "$cfg")"
        count="$(jq -e '.mutants | length | select(. > 0)' "$cfg")"
        # The exhaustive check on wrq names its own invariants: they must be the ones checked here.
        [ -e "$dir/.wrq.toml" ] || { echo "model $name: $dir/.wrq.toml is missing: the model would not be checked on wrq" >&2; exit 1; }
        wrq_invariants="$(sed -n 's/^invariants = \[\(.*\)\]$/\1/p' "$dir/.wrq.toml" | tr -d '" ' | tr ',' '\n' | sort)"
        [ "$(sed -n 's/^model = "\(.*\)"$/\1/p' "$dir/.wrq.toml")" = "$(jq -er '.spec' "$cfg")" ] || { echo "model $name: $dir/.wrq.toml names another model than $cfg" >&2; exit 1; }
        [ "$wrq_invariants" = "$(sort <<<"$invariants")" ] || { echo "model $name: the invariants of $dir/.wrq.toml differ from those of $cfg" >&2; exit 1; }
        # Only Quint's own verdict counts: an error (a misspelt name, a mutant that does not compile) has neither marker.
        holds() { local out; out="$(quint run "$1" --max-steps "$steps" --max-samples "$2" --invariants "${@:3}" 2>&1 || true)"; tee "tmp/quint/$name.log" <<<"$out" | grep '^\[ok\]' >/dev/null; }
        violated() { local out; out="$(quint run "$1" --max-steps "$steps" --max-samples "$2" --invariant "$3" 2>&1 || true)"; grep '^\[violation\]' <<<"$out" >/dev/null; }
        # shellcheck disable=SC2086
        phase invariants holds "$spec" "$samples" $invariants || { cat "tmp/quint/$name.log"; echo "model $name: an invariant does not hold" >&2; exit 1; }
        for witness in $witnesses; do
            phase "witness $witness" violated "$spec" "$samples" "$witness" || { echo "model $name: witness $witness is never reached" >&2; exit 1; }
        done
        if scenarios="$(jq -er '.scenarios // empty' "$cfg")"; then
            phase scenarios quint test "$dir/$scenarios" || { echo "model $name: a scenario failed" >&2; exit 1; }
        fi
        for i in $(seq 0 $((count - 1))); do
            knob="$(jq -er ".mutants[$i].knob" "$cfg")"; to="$(jq -er ".mutants[$i].to" "$cfg")"; violates="$(jq -er ".mutants[$i].violates" "$cfg")"
            mutant="tmp/quint/$name-$knob.qnt"
            sed -E "s/(pure val $knob =) [a-z0-9]+/\1 $to/" "$spec" >"$mutant"
            cmp -s "$spec" "$mutant" && { echo "model $name: knob $knob not found" >&2; exit 1; }
            phase "mutant $knob typecheck" check_types "$mutant" || { echo "model $name: with $knob = $to the model does not typecheck" >&2; exit 1; }
            phase "mutant $knob" violated "$mutant" 50000 "$violates" || { echo "model $name: with $knob = $to, $violates does not fail" >&2; exit 1; }
        done
        # A model with code to hold it to is replayed against that code: the executions of the model, the state compared after each step.
        if crate="$(jq -er '.crate' "$cfg" 2>/dev/null)"; then
            replay="$(jq -er '.replay' "$cfg")"
            phase replay run_replay "$crate" "$replay" || { cat "tmp/quint/$name-replay.log"; echo "model $name: the replay against $crate diverges" >&2; exit 1; }
        fi
        echo "model $name: ok ($(wc -w <<<"$invariants" | tr -d ' ') invariants, $(wc -w <<<"$witnesses" | tr -d ' ') witnesses, $count mutants)"
    done

# Check every model's invariants over its whole state space on wrq.
[no-exit-message]
quint-wrq:
    @just/scripts/quiet.sh quint-wrq {{ just_executable() }} quint-wrq-run

[private]
quint-wrq-run:
    #!/usr/bin/env bash
    set -euo pipefail
    shopt -s nullglob
    files=(specs/*/.wrq.toml)
    [ "${#files[@]}" -gt 0 ] || { echo "no specs/*/.wrq.toml: nothing to check" >&2; exit 1; }
    ids=()
    updated=
    # Unfinished jobs hold the queue. wrq leaves ended jobs alone.
    cancel_left() {
        if [ -n "$updated" ]; then rm -f "$updated"; fi
        for id in ${ids[@]+"${ids[@]}"}; do wrq cancel "$id" >/dev/null 2>&1 || true; done
    }
    trap cancel_left EXIT
    for file in "${files[@]}"; do
        job="$(basename "$(dirname "$file")")"
        id=$(wrq submit -f "$file" "$job")
        ids+=("$id")
        echo "[progress] $job: submitted as ${id:0:12}"
    done
    status=0
    for i in "${!files[@]}"; do
        file=${files[$i]}
        id=${ids[$i]}
        job="$(basename "$(dirname "$file")")"
        while :; do
            outcome=0
            wrq wait "$id" || outcome=$?
            # Exit 75 also covers manual pauses and interruptions. Only a cap is a size signal.
            [ "$outcome" -eq 75 ] || break
            wrq ls --json --at-cap --all-pages | jq -e --arg id "$id" 'any(.[]; .id == $id)' >/dev/null || break
            current=$(sed -n 's/^size = "\(.*\)"$/\1/p' "$file")
            case "$current" in
                small) next=medium ;;
                medium) next=big ;;
                big) echo "[progress] $job: stopped at the largest size"; break ;;
                *) echo "$file: unknown size '$current'" >&2; exit 1 ;;
            esac
            echo "[progress] $job: resuming at $next"
            updated=$(mktemp tmp/quint-size.XXXXXXXX)
            cp -p "$file" "$updated"
            sed "s/^size = \"$current\"$/size = \"$next\"/" "$file" > "$updated"
            grep -qx "size = \"$next\"" "$updated"
            wrq tla resume "$id" --size "$next"
            mv "$updated" "$file"
            updated=
        done
        if [ "$outcome" -eq 0 ]; then echo "[progress] $job: passed"; else echo "[progress] $job: FAILED"; status=1; fi
    done
    exit "$status"
