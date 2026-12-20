use super::*;

#[test]
fn dragging_only_invalidates_the_moving_side() {
    let mut layer = Outlines.layer();
    layer.moved(true);
    assert!(layer.dirty.front && !layer.dirty.rest);
    layer.moved(false);
    assert_eq!(layer.dirty, Dirty::BOTH);
    let mut other = Outlines.layer();
    other.moved(false);
    assert!(other.dirty.rest && !other.dirty.front);
    assert_eq!(other.bytes(), 0);
}

#[test]
fn partition_covers_each_instance_once_per_material() {
    let batches = [
        Batch {
            indices: 0..3,
            instances: 2..10,
            image: None,
        },
        Batch {
            indices: 3..6,
            instances: 2..10,
            image: Some(4),
        },
        Batch {
            indices: 6..9,
            instances: 10..11,
            image: None,
        },
    ];
    let selected = vec![6, 3, 5, 9, 1, 10];
    let p = Partition::new(&batches, selected.clone());
    assert_eq!(p.front.len(), 7);
    for src in &batches {
        for i in src.instances.clone() {
            let has = |part: &[Batch]| {
                part.iter()
                    .filter(|b| {
                        b.indices == src.indices && b.image == src.image && b.instances.contains(&i)
                    })
                    .count()
            };
            let take = usize::from(selected.contains(&i));
            assert_eq!((has(&p.front), has(&p.rest)), (take, 1 - take));
        }
    }
}
