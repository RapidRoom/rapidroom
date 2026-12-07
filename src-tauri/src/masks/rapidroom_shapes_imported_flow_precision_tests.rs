
use super::*;
use serde_json::json;

#[test]
fn tiny_imported_dabs_accumulate_and_erase_before_final_quantization() {
    let line =
        json!({"tool":"brush","brushSize":8,"feather":0,"flow":0.01,"points":[{"x":10,"y":10}]});
    let mut params = json!({"lines":vec![line;100]});
    let legacy = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
    assert_eq!(legacy.get_pixel(10, 10)[0], 0);
    params["highPrecisionAccumulation"] = json!(true);
    let precise = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
    assert_eq!(precise.get_pixel(10, 10)[0], 3);
    assert_eq!(precise.get_pixel(0, 0)[0], 0);
    params["lines"].as_array_mut().unwrap().push(
        json!({"tool":"eraser","brushSize":8,"feather":0,"flow":100,"points":[{"x":10,"y":10}]}),
    );
    let erased = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
    assert_eq!(erased.get_pixel(10, 10)[0], 0);
}

#[test]
fn existing_flow_parameters_keep_their_previous_rounding() {
    let line =
        json!({"tool":"brush","brushSize":8,"feather":0,"flow":5.69,"points":[{"x":10,"y":10}]});
    let mut params = json!({"lines":[line.clone(),line]});
    assert_eq!(
        generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0)).get_pixel(10, 10)[0],
        29
    );
    params["highPrecisionAccumulation"] = json!(true);
    assert_eq!(
        generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0)).get_pixel(10, 10)[0],
        28
    );
}
