import io
import json
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import sonar_results as sonar


class SonarResultsTest(unittest.TestCase):
    def test_lcov_totals_are_weighted_by_lines(self):
        counts = sonar.lcov_summary(["LF:2", "LH:2", "LF:10", "LH:8"])
        self.assertEqual(counts, {"linesFound": 12, "linesHit": 10, "lineCoverage": 83.33})
        with self.assertRaises(ValueError):
            sonar.lcov_summary([])

    def test_main_requires_overall_coverage(self):
        self.assertEqual(sonar.sonar_coverage([{"metric": "coverage", "value": "83.4"}], False), 83.4)
        with self.assertRaisesRegex(RuntimeError, "did not report coverage"):
            sonar.sonar_coverage([], False)

    def test_pr_distinguishes_no_executable_lines_from_zero_coverage(self):
        self.assertIsNone(sonar.sonar_coverage([], True))
        measures = [{"metric": "new_lines_to_cover", "periods": [{"value": "2"}]}]
        with self.assertRaisesRegex(RuntimeError, "did not report new_coverage"):
            sonar.sonar_coverage(measures, True)
        measures.append({"metric": "new_coverage", "periods": [{"value": "0.0"}]})
        self.assertEqual(sonar.sonar_coverage(measures, True), 0.0)

    @patch.dict("os.environ", SONAR_TOKEN="scanner-secret")
    @patch("sonar_results.time.sleep")
    @patch("sonar_results.urlopen")
    def test_public_pr_export(self, urlopen, sleep):
        responses = [
            {"task": {"status": "IN_PROGRESS"}},
            {"task": {"status": "SUCCESS", "analysisId": "scan"}},
            {"projectStatus": {"status": "ERROR"}},
            {"component": {"measures": []}},
            {"paging": {"total": 2}, "issues": [{"key": "a", "author": "private"}]},
            {"paging": {"total": 2}, "issues": [{"key": "b", "flows": ["private"]}]},
            {"paging": {"total": 1}, "hotspots": [{"key": "c", "assignee": "private"}]},
        ]
        urlopen.side_effect = [io.BytesIO(json.dumps(r).encode()) for r in responses]
        analysis = sonar.wait_for_analysis("job")
        report = sonar.report("project", analysis, {"pullRequest": "16"})
        self.assertEqual(report["qualityGate"]["status"], "ERROR")
        self.assertEqual(report["issues"], [{"key": "a"}, {"key": "b"}])
        self.assertEqual(report["hotspots"], [{"key": "c"}])
        sleep.assert_called_once_with(5)

        requests = [call.args[0] for call in urlopen.call_args_list]
        for request in requests[:2]:
            self.assertEqual(request.get_header("Authorization"), "Bearer scanner-secret")
        for request in requests[2:]:
            self.assertFalse(request.has_header("Authorization"))
        queries = [parse_qs(urlsplit(req.full_url).query) for req in requests]
        self.assertEqual(queries[2], {"analysisId": ["scan"]})
        for params in queries[3:]:
            self.assertEqual(params["pullRequest"], ["16"])
            self.assertNotIn("branch", params)
        self.assertIn("new_coverage", queries[3]["metricKeys"][0])
        self.assertIn("new_lines_to_cover", queries[3]["metricKeys"][0])
        self.assertEqual(queries[4]["resolved"], ["false"])
        self.assertEqual(queries[5]["p"], ["2"])

    @patch("sonar_results.api")
    def test_main_with_no_findings(self, api):
        api.side_effect = [
            {"projectStatus": {"status": "OK"}},
            {"component": {"measures": [{"metric": "bugs", "value": "0"}]}},
            {"paging": {"total": 0}, "issues": []},
            {"paging": {"total": 0}, "hotspots": []},
        ]
        result = sonar.report("project", "scan", {"branch": "main"})
        self.assertEqual(result["measures"][0]["value"], "0")
        for call in api.call_args_list[1:]:
            self.assertEqual(call.kwargs["branch"], "main")
        self.assertNotIn("new_", api.call_args_list[1].kwargs["metricKeys"])

    @patch("sonar_results.api", return_value={"task": {"status": "FAILED"}})
    def test_failed_scan_stops_export(self, api):
        with self.assertRaisesRegex(RuntimeError, "FAILED"):
            sonar.wait_for_analysis("job")

    @patch("sonar_results.api", return_value={"paging": {"total": 1}, "issues": []})
    def test_incomplete_search_is_an_error(self, api):
        with self.assertRaisesRegex(RuntimeError, "Incomplete"):
            sonar.findings("issues")


if __name__ == "__main__":
    unittest.main()
