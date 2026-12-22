//! What the report of a browser self-test says before any verdict is made
//! of it: whether the sidecar judged anything at all (F77).

use crate::contract::{FindingStatus, SelftestResponse};

impl SelftestResponse {
    /// Whether any check was judged. A report without one read no page and
    /// tested nothing: it is neither a pass nor a failure of the persona,
    /// whatever its `passed` says. A sidecar of before contract 1.12.0 says
    /// `true` there, a later one `false`.
    #[must_use]
    pub fn judged_anything(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.status != FindingStatus::Unknown)
    }

    /// The score, when there is one: the contract's field is a hundred for
    /// want of a check, which is no score of the persona's.
    #[must_use]
    pub fn known_score(&self) -> Option<f64> {
        self.judged_anything().then_some(self.score)
    }
}

#[cfg(test)]
mod tests {
    use crate::contract::{EXAMPLES_JSON, FindingStatus, SelftestResponse};

    #[test]
    fn a_report_that_judged_nothing_has_no_score() {
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut report: SelftestResponse =
            serde_json::from_value(examples["SelftestResponse"][0].clone()).unwrap();
        // The example read one page of two.
        assert!(report.judged_anything());
        assert_eq!(report.known_score(), Some(100.0));

        for finding in &mut report.findings {
            finding.status = FindingStatus::Unknown;
        }
        // What a sidecar of before 1.12.0 says, and what one says since.
        for passed in [true, false] {
            report.passed = passed;
            assert!(!report.judged_anything());
            assert_eq!(report.known_score(), None);
        }
        // Every verdict but `unknown` is a check that was judged.
        for status in [
            FindingStatus::Pass,
            FindingStatus::Warn,
            FindingStatus::Fail,
        ] {
            report.findings[0].status = status;
            assert!(report.judged_anything());
        }
        report.findings.clear();
        assert_eq!(report.known_score(), None);
    }
}
