use super::*;
use serde_json::json;

#[test]
fn non_object_parameters_are_left_alone() {
    for bad in [json!("x"), json!(7), json!(true), json!([1])] {
        let mut sub_mask = json!({"type": "ai-depth", "parameters": bad});
        set_mask_data(&mut sub_mask, "data".into(), Some(2.0));
        assert_eq!(sub_mask["parameters"], bad);
    }
}

#[test]
fn object_or_missing_parameters_get_the_data() {
    let mut sub_mask = json!({"type": "ai-depth", "parameters": {"a": 1}});
    set_mask_data(&mut sub_mask, "data".into(), Some(2.0));
    assert_eq!(
        sub_mask["parameters"],
        json!({"a": 1, "maskDataBase64": "data", "maskScale": 2.0})
    );
    let mut sub_mask = json!({"type": "ai-depth"});
    set_mask_data(&mut sub_mask, "data".into(), None);
    assert_eq!(sub_mask["parameters"]["maskDataBase64"], "data");
}
