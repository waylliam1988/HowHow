use super::*;

#[test]
fn bounded_read_range_union_and_authority() -> anyhow::Result<()> {
    let run = RunId::new();
    let bytes = b"abcd";
    let current = version(bytes);
    let domains: Vec<_> = (0..=bytes.len())
        .flat_map(|start| (start..=bytes.len()).map(move |end| (start, end)))
        .collect();
    for &(a, b) in &domains {
        for &(c, d) in &domains {
            let read = |start, end, source| ReadReference {
                run_id: run.clone(),
                path: "fixture.txt".into(),
                version: current.clone(),
                start_byte: start,
                end_byte: end,
                complete: false,
                source,
            };
            let read_ref = read(a, b, ReadSource::Read);
            for source in [ReadSource::Read, ReadSource::Write] {
                let other = read(c, d, source);
                for pair in [
                    [read_ref.clone(), other.clone()],
                    [other.clone(), read_ref.clone()],
                ] {
                    for require_read in [false, true] {
                        let got =
                            authorized_ranges(&pair, &run, "fixture.txt", bytes, require_read)?;
                        assert!(got.windows(2).all(|w| w[0].end < w[1].start));
                        assert!(got.iter().all(|r| r.start <= r.end && r.end <= bytes.len()));
                        let expected = |i| {
                            (a..b).contains(&i)
                                || ((!require_read || source == ReadSource::Read)
                                    && (c..d).contains(&i))
                        };
                        for i in 0..bytes.len() {
                            assert_eq!(got.iter().any(|r| r.contains(&i)), expected(i));
                        }
                        assert_eq!(
                            covers_file(&got, bytes.len()),
                            (0..bytes.len()).all(expected)
                        );
                    }
                    assert!(authorized_ranges(&pair, &run, "fixture.txt", b"abce", false).is_err());
                }
            }
        }
    }
    let zero = ReadReference {
        run_id: run.clone(),
        path: "fixture.txt".into(),
        version: version(b""),
        start_byte: 0,
        end_byte: 0,
        complete: true,
        source: ReadSource::Write,
    };
    assert!(
        authorized_ranges(std::slice::from_ref(&zero), &run, "fixture.txt", b"", true).is_err()
    );
    let read = ReadReference {
        source: ReadSource::Read,
        ..zero
    };
    assert!(covers_file(
        &authorized_ranges(&[read], &run, "fixture.txt", b"", true)?,
        0
    ));
    Ok(())
}
