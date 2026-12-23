use super::*;

#[test]
fn sparse_format_preserves_raw_words_and_repeated_tags() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut slots = [[0; 9]; 4];
    // 键不是浮点数；零键有残值也不能吞掉。重复短标签不能折叠为一个槽。
    slots[1] = [
        u32::MAX,
        1f32.to_bits(),
        0,
        0,
        3.75f32.to_bits(),
        0,
        0,
        0,
        0,
    ];
    slots[2][7] = (-0.0f32).to_bits();
    slots[3][0] = u32::MAX;
    let info = write_snapshot(directory.path(), "pilot.bin", &slots)?;
    assert_eq!(
        info,
        json!({"file":"pilot.bin","occupied":2,"records":3,"history":{"0":1,"3":1}})
    );
    let bytes = std::fs::read(directory.path().join("pilot.bin"))?;
    assert_eq!(bytes.len(), 16 + 3 * 40);
    assert_eq!(&bytes[..8], b"RWCAUD01");
    let (raw, remainder) = bytes[8..].as_chunks::<4>();
    assert!(remainder.is_empty());
    let words = raw
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect::<Vec<_>>();
    assert_eq!(&words[..2], &[4, 10]);
    let (records, remainder) = words[2..].as_chunks::<10>();
    assert!(remainder.is_empty());
    for (i, record) in records.iter().enumerate() {
        assert_eq!(record[0] as usize, i + 1);
        assert_eq!(record[1..], slots[i + 1]);
    }
    assert!(write_snapshot(directory.path(), "pilot.bin", &slots).is_err());
    Ok(())
}

#[test]
fn count_membership_tag_and_value_changes_separately() -> Result<()> {
    let mut a = [[0; 9]; 5];
    a[0][0] = 7;
    a[1][0] = 11;
    a[2][0] = 11;
    let mut b = a;
    b[0][0] = 0;
    b[1][0] = 13;
    b[1][4] = 1f32.to_bits();
    b[2][1] = (-0.0f32).to_bits();
    b[3][8] = 0.125f32.to_bits();
    assert_eq!(compare(&a, &a)?["equal"], true);
    assert_eq!(
        compare(&a, &b)?,
        json!({"equal":false,"changed_slots":4,"changed_occupancy":1,
        "changed_keys":2,"changed_values":3,"same_key_changed_values":1})
    );
    assert!(compare(&a, &b[..4]).is_err());
    Ok(())
}

#[test]
fn reject_invalid_values_including_empty_slots() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (k, i, v) in [(0, 1, f32::INFINITY), (1, 8, f32::NAN), (1, 4, -1.0)] {
        let mut bad = [0; 9];
        bad[0] = k;
        bad[i] = v.to_bits();
        let err = write_snapshot(dir.path(), &format!("{i}.bin"), &[bad]).unwrap_err();
        assert!(err.to_string().contains("缓存槽 0"));
    }
    Ok(())
}
