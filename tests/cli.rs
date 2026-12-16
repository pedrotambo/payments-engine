//! Runs the binary the way the grader does, on the fixture cases and on fatal inputs.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

fn engine(args: &[&Path]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_payments-engine"))
        .args(args)
        .output()
}

fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// Rows come out in any order (README rule 14), so account lines are compared as a set.
fn assert_same_accounts(case: &str, actual: &str, expected: &str) {
    let mut actual: Vec<&str> = actual.lines().collect();
    let mut expected: Vec<&str> = expected.lines().collect();
    assert_eq!(actual.first(), expected.first(), "{case}: header");
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{case}: accounts");
}

fn assert_fails_with_empty_stdout(output: &Output) {
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn every_fixture_case_prints_its_expected_accounts_and_warnings() -> TestResult {
    let mut cases = 0;
    for entry in fs::read_dir(tests_dir().join("fixtures"))? {
        let dir = entry?.path();
        let case = dir.display().to_string();
        let output = engine(&[&dir.join("input.csv")])?;
        assert!(output.status.success(), "{case}: exit status");
        let expected = fs::read_to_string(dir.join("expected.csv"))?;
        assert_same_accounts(&case, &String::from_utf8(output.stdout)?, &expected);
        let warnings = fs::read_to_string(dir.join("warnings.txt"))?;
        assert_eq!(
            String::from_utf8(output.stderr)?,
            warnings,
            "{case}: warnings"
        );
        cases += 1;
    }
    assert!(cases > 0);
    Ok(())
}

#[test]
fn fails_without_an_argument_or_with_more_than_one() -> TestResult {
    assert_fails_with_empty_stdout(&engine(&[])?);
    let input = tests_dir().join("fixtures/spec_example/input.csv");
    assert_fails_with_empty_stdout(&engine(&[&input, &input])?);
    Ok(())
}

#[test]
fn fails_when_the_file_does_not_exist() -> TestResult {
    assert_fails_with_empty_stdout(&engine(&[&tests_dir().join("no_such_file.csv")])?);
    Ok(())
}

#[test]
fn fails_when_the_header_is_invalid() -> TestResult {
    assert_fails_with_empty_stdout(&engine(&[&tests_dir().join("fatal/invalid_header.csv")])?);
    Ok(())
}
