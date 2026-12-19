"""Export the public results of a completed SonarQube Cloud scan."""

import json
import os
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


def api(endpoint, **params):
    request = Request(f"https://sonarcloud.io/api/{endpoint}?{urlencode(params)}")
    # Only the task poll may use the scanner credential. Artifact data must
    # already be readable anonymously, even if the project becomes private.
    if endpoint == "ce/task":
        request.add_unredirected_header("Authorization", "Bearer " + os.environ["SONAR_TOKEN"])
    for attempt in range(3):
        try:
            with urlopen(request, timeout=30) as response:
                return json.load(response)
        except HTTPError as error:
            if attempt == 2 or error.code not in (429, 502, 503, 504):
                raise RuntimeError(f"{endpoint} returned HTTP {error.code}") from error
            time.sleep(int(error.headers.get("Retry-After", 5)))


def wait_for_analysis(task_id):
    deadline = time.monotonic() + 300
    while time.monotonic() < deadline:
        task = api("ce/task", id=task_id)["task"]
        if task["status"] == "SUCCESS":
            return task["analysisId"]
        if task["status"] not in ("PENDING", "IN_PROGRESS"):
            raise RuntimeError(f"SonarQube task ended with {task['status']}")
        time.sleep(5)
    raise TimeoutError("SonarQube processing took longer than five minutes")


def findings(kind, **params):
    # Exclude authors, assignees, comments, source flows and user directories.
    fields = (
        "key", "rule", "ruleKey", "component", "line", "message", "type",
        "severity", "impacts", "status", "resolution", "securityCategory",
        "vulnerabilityProbability",
    )
    items = []
    page = 1
    while True:
        result = api(f"{kind}/search", **params, p=page, ps=500)
        rows = result[kind]
        items.extend({k: row[k] for k in fields if k in row} for row in rows)
        if len(items) == result["paging"]["total"]:
            return items
        if not rows or len(items) > result["paging"]["total"]:
            raise RuntimeError(f"Incomplete {kind} search results")
        page += 1


def lcov_summary(lines):
    found = hit = 0
    for line in lines:
        if line.startswith("LF:"):
            found += int(line[3:])
        elif line.startswith("LH:"):
            hit += int(line[3:])
    if not found or not 0 <= hit <= found:
        raise ValueError("Invalid or empty LCOV line counts")
    return {"linesFound": found, "linesHit": hit, "lineCoverage": round(100 * hit / found, 2)}


def sonar_coverage(measures, pr):
    # SonarQube returns PR values in periods. A workflow-only PR can
    # legitimately have no executable new lines and no coverage measure.
    values = {}
    for measure in measures:
        periods = measure.get("periods") or [measure]
        values[measure["metric"]] = periods[0].get("value")
    metric = "new_coverage" if pr else "coverage"
    if values.get(metric) is None:
        if pr and not int(values.get("new_lines_to_cover") or 0):
            return None
        raise RuntimeError(f"SonarQube did not report {metric}. Check the Rust LCOV import.")
    return float(values[metric])


def report(project, analysis, scope):
    metrics = "bugs,vulnerabilities,code_smells,security_hotspots,coverage,lines_to_cover,duplicated_lines_density"
    if "pullRequest" in scope:
        metrics = ",".join("new_" + key for key in metrics.split(","))
    gate = api("qualitygates/project_status", analysisId=analysis)["projectStatus"]
    measures = api("measures/component", component=project, metricKeys=metrics, **scope)
    return {
        "project": project,
        "analysisId": analysis,
        **scope,
        "qualityGate": gate,
        "measures": measures["component"]["measures"],
        "issues": findings("issues", componentKeys=project, resolved="false", **scope),
        "hotspots": findings("hotspots", projectKey=project, **scope),
    }


def main():
    # Read identifiers only. Never send a token to a URL from the checkout.
    lines = Path(".scannerwork/report-task.txt").read_text().splitlines()
    task = dict(line.split("=", 1) for line in lines if "=" in line)
    analysis = wait_for_analysis(task["ceTaskId"])
    pr = os.environ.get("PR_NUMBER")
    scope = {"pullRequest": pr} if pr else {"branch": os.environ["GITHUB_REF_NAME"]}
    data = report(task["projectKey"], analysis, scope)
    data["commit"] = os.environ["SCAN_SHA"]
    with open("lcov.info") as lcov:
        data["lcov"] = lcov_summary(lcov)
    coverage = sonar_coverage(data["measures"], pr)
    coverage_text = "N/A (no new lines to cover)" if coverage is None else f"{coverage}%"
    output = Path(os.environ["RUNNER_TEMP"]) / "sonar-results.json"
    output.write_text(json.dumps(data, indent=2) + "\n")
    summary = (
        f"SonarQube quality gate **{data['qualityGate']['status']}** · "
        f"{len(data['issues'])} unresolved issues · {len(data['hotspots'])} security hotspots\n\n"
        f"LCOV line coverage **{data['lcov']['lineCoverage']}%** · "
        f"SonarQube {'new code' if pr else 'overall'} coverage **{coverage_text}**"
    )
    print(summary)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as notes:
        print(summary, file=notes)


if __name__ == "__main__":
    main()
