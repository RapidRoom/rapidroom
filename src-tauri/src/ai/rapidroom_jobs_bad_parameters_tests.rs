use super::*;

fn results_for(id: &str) -> JobResults {
    let mut sub_masks = HashMap::new();
    sub_masks.insert(
        id.to_string(),
        (
            json!("x"),
            json!({"maskDataBase64": "AAAA", AI_SOURCE_KEY: "src"}),
        ),
    );
    JobResults {
        sub_masks,
        no_results: HashMap::new(),
        maps: Vec::new(),
    }
}

#[test]
fn plan_schedules_no_job_for_non_object_parameters() {
    let adjustments = json!({"masks": [{"subMasks": [
        {"type": "ai-foreground", "id": "m1", "parameters": "x"},
        {"type": "ai-sky", "id": "m2", "parameters": {}},
    ]}]});
    let jobs = plan(&adjustments, "/photos/IMG_0001.jpg", "src");
    let ids: Vec<&str> = jobs
        .iter()
        .filter_map(|job| match job {
            Job::Mask { sub_mask_id, .. } => Some(sub_mask_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["m2"]);
}

#[test]
fn non_object_parameters_skip_the_mask_instead_of_panicking() {
    for bad in [json!("x"), json!(7), json!(true), json!([1, 2])] {
        let mut adjustments = json!({"masks": [{"subMasks": [
            {"type": "ai-foreground", "id": "m1", "parameters": bad},
            {"type": "ai-sky", "id": "m2", "parameters": {}},
        ]}]});
        let mut results = results_for("m1");
        results.sub_masks.insert(
            "m2".into(),
            (
                json!({}),
                json!({"maskDataBase64": "BBBB", AI_SOURCE_KEY: "src"}),
            ),
        );
        let (committed, _) = apply_results(&mut adjustments, "src", &results);
        assert_eq!(adjustments["masks"][0]["subMasks"][0]["parameters"], bad);
        assert!(!committed.contains_key("m1"));
        assert!(committed.contains_key("m2"));

        let mut incoming = adjustments.clone();
        reconcile_ai_results(&mut incoming, &adjustments, "src", true);
        assert!(ai_sub_masks(&adjustments).all(|(_, m)| m["id"] != "m1"));
    }
}

#[test]
fn a_background_mask_without_a_subject_is_done_and_not_made_again() {
    let mut adjustments = json!({"masks": [{"subMasks": [
        {"type": "ai-foreground", "id": "m1", "invert": true, "parameters": {"feather": 10}},
    ]}]});
    let sub_mask = &adjustments["masks"][0]["subMasks"][0];
    assert!(selects_background(MaskKind::Foreground, sub_mask));
    assert!(!selects_background(MaskKind::Sky, sub_mask));
    let mut results = results_for("m1");
    results.sub_masks.insert(
        "m1".to_string(),
        (
            sub_mask["parameters"].clone(),
            json!({"maskDataBase64": crate::masks::ai::NO_BITMAP, AI_SOURCE_KEY: "src"}),
        ),
    );
    apply_results(&mut adjustments, "src", &results);
    assert_eq!(
        mask_data(&adjustments["masks"][0]["subMasks"][0]["parameters"]),
        Some(crate::masks::ai::NO_BITMAP)
    );
    assert!(plan(&adjustments, "/photos/IMG_0001.jpg", "src").is_empty());
    assert!(!plan(&adjustments, "/photos/IMG_0002.jpg", "other").is_empty());
}
