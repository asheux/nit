#!/usr/bin/env bash
# Exercise the workflow's actual Bash with a fake GitHub API, offline.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ruby -ryaml -e 'puts YAML.safe_load(File.read(ARGV[0])).fetch("jobs").fetch("retry").fetch("steps").fetch(0).fetch("run")' \
  .github/workflows/retry-macos.yml > "$work/retry.sh"

# Inspect the same matrix and required gate that the recovery job targets.
ruby -ryaml - <<'RUBY'
def workflow(name)
  YAML.safe_load(File.read(".github/workflows/#{name}.yml"))
end

def triggers(name)
  config = workflow(name)
  # Psych versions using YAML 1.1 parse an unquoted "on" as true.
  config.fetch("on") { config.fetch(true) }
end

%w[ci secret-scan].each do |name|
  events = triggers(name)
  abort "#{name} should run on PRs only once" unless events.key?("pull_request") && !events.key?("push")
end
abort "Release tags must still publish" unless triggers("release").dig("push", "tags") == ["v*"]
jobs = workflow("ci").fetch("jobs")
test = jobs.fetch("test")
matrix = test.fetch("strategy").fetch("matrix").fetch("include")
expected = %q{${{ github.run_attempt == '2' && github.triggering_actor == 'github-actions[bot]' && matrix.fallback || matrix.os }}}
abort "Unexpected runner policy" unless test["runs-on"] == expected
abort "Unexpected test check name" unless test["name"] == "Test (#{expected.sub('|| matrix.os', '|| matrix.check_name || matrix.os')})"
fallbacks = matrix.select { |row| row.key?("fallback") }
abort "Only the Apple Silicon job may change labels" unless fallbacks.size == 1 &&
  fallbacks.first.values_at("check_name", "os", "fallback") == ["macOS arm64", "macos-15", "macos-26-intel"]
steps = test.fetch("steps")
apple = steps.find { |step| step["id"] == "apple" }
abort "Missing architecture check" unless apple && apple["if"] == "matrix.os == 'macos-15'" &&
  apple.fetch("run").include?('[[ "$(uname -s)" == Darwin && "$(uname -m)" == "$EXPECTED_ARCH" ]]') &&
  apple.fetch("env").fetch("EXPECTED_ARCH") == expected.sub("matrix.fallback || matrix.os", "'x86_64' || 'arm64'")
cross = steps.find { |step| step["if"] == "runner.os == 'macOS' && runner.arch == 'X64'" }
abort "Intel recovery must also compile ARM tests" unless cross && !cross["continue-on-error"] &&
  cross.fetch("run").include?("cargo test --workspace --locked --no-run --target aarch64-apple-darwin")
suite = steps.find { |step| step["run"] == "cargo test --workspace --locked --no-fail-fast" }
abort "Recovery must run the full suite" unless suite && !suite["if"] &&
  !suite["continue-on-error"] && !test["continue-on-error"]
gate = jobs.fetch("ci-pass")
abort "CI Pass must require the test matrix" unless gate.fetch("needs").include?("test") &&
  gate.fetch("steps").any? { |s| s["run"].to_s.include?('"${{ needs.test.result }}" != "success"') }
RUBY

export GITHUB_REPOSITORY=test/nit GITHUB_EVENT_PATH="$work/event.json"
export PATH="$work:$PATH"
cat > "$work/gh" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
case "$*" in
  'api repos/test/nit/actions/runs/42/attempts/1/jobs?per_page=100') echo "$jobs_fixture" ;;
  'api repos/test/nit/actions/runs/42/attempts/2/jobs?per_page=100') echo "$second_fixture" ;;
  'api repos/test/nit/check-runs/7/annotations'|'api repos/test/nit/check-runs/8/annotations')
    echo "$annotations_fixture" ;;
  'api repos/test/nit/pulls/3') echo "$pr_fixture" ;;
  'api repos/test/nit/branches/main --jq .commit.sha') echo "$tip_fixture" ;;
  "api repos/test/nit/actions/workflows/ci.yml/runs?event=$event_fixture&head_sha=abc&per_page=1")
    echo "$runs_fixture" ;;
  'api --method POST repos/test/nit/actions/jobs/7/rerun') echo 7 >> "$requests" ;;
  'api --method POST repos/test/nit/actions/jobs/8/rerun') echo 8 >> "$requests" ;;
  *) echo "Unexpected call to gh $*" >&2; exit 1 ;;
esac
MOCK
chmod +x "$work/gh"
export requests="$work/requests"

check() (
  export event_fixture=$1
  attempt=${3:-1}
  expected=""
  export jobs_fixture='{"total_count":3,"jobs":[
    {"id":7,"name":"Test (macOS arm64)","status":"completed","conclusion":"cancelled",
     "labels":["macos-15"],"runner_id":0,"runner_name":"","steps":[]},
    {"name":"Test (ubuntu-24.04)","status":"completed","conclusion":"success"},
    {"name":"CI Pass","status":"completed","conclusion":"failure"}]}'
  export annotations_fixture='[{"annotation_level":"failure","message":"The job was not acquired by Runner of type hosted even after multiple attempts"},
    {"annotation_level":"notice","message":"macOS arm64 capacity constraints"}]'
  export pr_fixture='{"state":"open","head":{"sha":"abc"},"base":{"sha":"def"}}'
  export tip_fixture=abc
  export runs_fixture second_fixture
  runs_fixture=$(jq -n --argjson n "$attempt" \
    '{workflow_runs:[{id:42,run_attempt:$n,status:"completed",conclusion:"failure"}]}')
  second_fixture=$(jq '.jobs[0].id = 8 | .jobs[0].labels = ["macos-26"]' <<<"$jobs_fixture")
  case "$2" in
    retry) expected=7 ;;
    retry-again) expected=8 ;;
    intel-fallback|intel-wrong-attempt|intel-started|intel-test-failure)
      second_fixture=$(jq '.jobs[0].name = "Test (macos-26-intel)" | .jobs[0].labels = ["macos-26-intel"]' <<<"$second_fixture")
      case "$2" in
        intel-fallback) expected=8 ;;
        intel-wrong-attempt) jobs_fixture="$second_fixture" ;;
        intel-started) second_fixture=$(jq '.jobs[0].runner_id = 123' <<<"$second_fixture") ;;
        intel-test-failure) second_fixture=$(jq '.jobs[0].conclusion = "failure"' <<<"$second_fixture") ;;
      esac ;;
    previous-workflow)
      jobs_fixture=$(jq '.jobs[0].name = "Test (macos-26)" | .jobs[0].labels = ["macos-26"]' <<<"$jobs_fixture")
      second_fixture=$(jq '.jobs[0].id = 8' <<<"$jobs_fixture")
      expected=8 ;;
    unexpected-label) jobs_fixture=$(jq '.jobs[0].labels = ["macos-26"]' <<<"$jobs_fixture") ;;
    wrong-second-image) second_fixture=$(jq '.jobs[0].labels = ["macos-15"]' <<<"$second_fixture") ;;
    legacy-wrong-label) jobs_fixture=$(jq '.jobs[0].name = "Test (macos-26)"' <<<"$jobs_fixture") ;;
    intel) second_fixture=$(jq '.jobs[0].labels = ["macos-15-intel"]' <<<"$second_fixture") ;;
    second-failed) second_fixture=$(jq '.jobs[0].conclusion = "failure"' <<<"$second_fixture") ;;
    named-runner) jobs_fixture=$(jq '.jobs[0].runner_name = "hosted"' <<<"$jobs_fixture") ;;
    mixed-failures)
      annotations_fixture=$(jq '. + [{"annotation_level":"failure","message":"Manual cancellation"}]' <<<"$annotations_fixture") ;;
    base-changed) pr_fixture=$(jq '.base.sha = "new"' <<<"$pr_fixture") ;;
    run-cancelled) runs_fixture=$(jq '.workflow_runs[0].conclusion = "cancelled"' <<<"$runs_fixture") ;;
    exhausted) ;;
    second-started) second_fixture=$(jq '.jobs[0].steps = [{}]' <<<"$second_fixture") ;;
    started) jobs_fixture=$(jq '.jobs[0].runner_id = 123' <<<"$jobs_fixture") ;;
    test-failed) jobs_fixture=$(jq '.jobs[0].conclusion = "failure"' <<<"$jobs_fixture") ;;
    peer-failed) jobs_fixture=$(jq '.jobs[1].conclusion = "failure"' <<<"$jobs_fixture") ;;
    incomplete) jobs_fixture=$(jq '.total_count = 101' <<<"$jobs_fixture") ;;
    cancelled) annotations_fixture='[]' ;;
    new-commit) pr_fixture=$(jq '.head.sha = "new"' <<<"$pr_fixture") ;;
    closed) pr_fixture=$(jq '.state = "closed"' <<<"$pr_fixture") ;;
    reopened) runs_fixture=$(jq '.workflow_runs[0].id = 43' <<<"$runs_fixture") ;;
    retried) runs_fixture=$(jq '.workflow_runs[0].run_attempt = 2' <<<"$runs_fixture") ;;
    moved) tip_fixture=new ;;
    *) exit 1 ;;
  esac
  echo "Checking $1 $2 on attempt $attempt"
  jq -n --arg event "$1" --argjson n "$attempt" '{workflow_run: {id:42, event:$event, run_attempt:$n, head_sha:"abc",
    head_branch:"main", pull_requests:[{number:3,base:{sha:"def"}}]}}' > "$GITHUB_EVENT_PATH"
  : > "$requests"
  bash "$work/retry.sh"
  [[ $(cat "$requests") == "$expected" ]]
)

for scenario in retry started test-failed peer-failed incomplete cancelled new-commit closed reopened retried \
    unexpected-label legacy-wrong-label named-runner mixed-failures base-changed run-cancelled; do
  check pull_request "$scenario"
done
check pull_request intel-wrong-attempt
for scenario in retry-again test-failed second-started second-failed intel previous-workflow wrong-second-image \
    intel-fallback intel-started intel-test-failure; do
  check pull_request "$scenario" 2
done
check pull_request exhausted 3
check push retry
check push retry-again 2
check push moved
