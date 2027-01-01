//! Small synthetic models, run through ONNX Runtime before and after the rewrite.
use super::*;
use ort::value::Tensor;

struct Layer {
    /// Input channels, output channels per group, kernel height and width.
    weight: [i64; 4],
    bias: Option<usize>,
    attributes: Vec<Vec<u8>>,
}

fn values(count: usize) -> Vec<f32> {
    (0..count)
        .map(|i| ((i * 37 + 11) % 101) as f32 / 101.0 - 0.45)
        .collect()
}

fn initializer(name: &str, dims: &[i64]) -> Vec<u8> {
    let mut out = Vec::new();
    for &dim in dims {
        put_int(&mut out, TENSOR_DIMS, dim);
    }
    put_int(&mut out, TENSOR_DATA_TYPE, FLOAT as i64);
    put_bytes(&mut out, TENSOR_NAME, name.as_bytes());
    let bytes: Vec<u8> = values(dims.iter().product::<i64>() as usize)
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    put_bytes(&mut out, TENSOR_RAW_DATA, &bytes);
    out
}

/// A float32 `ValueInfoProto` with free dimensions.
fn value_info(name: &str) -> Vec<u8> {
    let (mut shape, mut tensor, mut kind, mut out) = (vec![], vec![], vec![], vec![]);
    for dim in ["n", "c", "h", "w"] {
        let mut dimension = Vec::new();
        put_bytes(&mut dimension, 2, format!("{name}_{dim}").as_bytes());
        put_bytes(&mut shape, 1, &dimension);
    }
    put_int(&mut tensor, 1, FLOAT as i64);
    put_bytes(&mut tensor, 2, &shape);
    put_bytes(&mut kind, 1, &tensor);
    put_bytes(&mut out, VALUE_INFO_NAME, name.as_bytes());
    put_bytes(&mut out, 2, &kind);
    out
}

fn model_of(nodes: &[Node], initializers: &[Vec<u8>], outputs: &[&str], opset: i64) -> Vec<u8> {
    let (mut graph, mut import, mut model) = (vec![], vec![], vec![]);
    nodes.iter().for_each(|node| node.encode(&mut graph));
    put_bytes(&mut graph, 2, b"test");
    for initializer in initializers {
        put_bytes(&mut graph, GRAPH_INITIALIZER, initializer);
    }
    put_bytes(&mut graph, GRAPH_INPUT, &value_info("x"));
    for output in outputs {
        put_bytes(&mut graph, GRAPH_OUTPUT, &value_info(output));
    }
    put_int(&mut import, OPSET_VERSION, opset);
    put_int(&mut model, 1, 8);
    put_bytes(&mut model, MODEL_GRAPH, &graph);
    put_bytes(&mut model, MODEL_OPSET_IMPORT, &import);
    model
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn layer(output: &str, attributes: &[Vec<u8>]) -> Node {
    let inputs = names(&["x", "weight"]);
    Node::new(
        output,
        "ConvTranspose",
        inputs,
        names(&[output]),
        attributes,
    )
}

fn model(case: &Layer) -> Vec<u8> {
    let mut node = layer("y", &case.attributes);
    let mut initializers = vec![initializer("weight", &case.weight)];
    if let Some(channels) = case.bias {
        node.inputs.push("bias".into());
        initializers.push(initializer("bias", &[channels as i64]));
    }
    model_of(&[node], &initializers, &["y"], 17)
}

fn run(model: &[u8], channels: usize) -> (Vec<i64>, Vec<f32>) {
    run_on(model, [2, channels, 5, 7]).remove(0)
}

fn run_on(model: &[u8], input: [usize; 4]) -> Vec<(Vec<i64>, Vec<f32>)> {
    static RUNTIME: std::sync::Once = std::sync::Once::new();
    RUNTIME.call_once(|| {
        let name = if cfg!(target_os = "windows") {
            "onnxruntime.dll"
        } else if cfg!(target_os = "macos") {
            "libonnxruntime.dylib"
        } else {
            "libonnxruntime.so"
        };
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
        ort::init_from(resources.join(name)).unwrap();
    });
    let input = Tensor::from_array((input, values(input.iter().product()))).unwrap();
    let mut session = crate::ai::models::session_builder()
        .unwrap()
        .with_intra_threads(1)
        .unwrap()
        .commit_from_memory(model)
        .unwrap();
    let outputs = session.run(ort::inputs![input]).unwrap();
    (0..outputs.len())
        .map(|i| {
            let (shape, data) = outputs[i].try_extract_tensor::<f32>().unwrap();
            (shape.to_vec(), data.to_vec())
        })
        .collect()
}

fn op_types(model: &[u8]) -> Vec<String> {
    let model = fields(model).unwrap();
    let graph = bytes_fields(&model, MODEL_GRAPH).next().unwrap();
    bytes_fields(&fields(graph).unwrap(), GRAPH_NODE)
        .map(|node| Node::parse(node).unwrap().op_type)
        .collect()
}

#[test]
fn rewritten_layers_compute_the_same_result() {
    let cases = [
        // Different padding on every side of a kernel that isn't square.
        (
            Layer {
                weight: [3, 4, 3, 2],
                bias: Some(4),
                attributes: vec![ints_attribute("pads", &[0, 1, 2, 0])],
            },
            false,
            vec!["Conv"],
        ),
        (
            Layer {
                weight: [2, 5, 3, 3],
                bias: None,
                attributes: vec![],
            },
            false,
            vec!["Conv"],
        ),
        (
            Layer {
                weight: [3, 4, 2, 2],
                bias: Some(4),
                attributes: vec![ints_attribute("strides", &[2, 2])],
            },
            true,
            vec!["Conv", "DepthToSpace"],
        ),
        (
            Layer {
                weight: [2, 3, 3, 3],
                bias: None,
                attributes: vec![ints_attribute("strides", &[3, 3])],
            },
            true,
            vec!["Conv", "DepthToSpace"],
        ),
    ];
    for (case, depth_to_space, expected) in cases {
        let original = model(&case);
        let (rewritten, converted) = rewrite(&original, depth_to_space).unwrap().unwrap();
        assert_eq!(converted, 1);
        assert_eq!(op_types(&rewritten), expected);

        let channels = case.weight[0] as usize;
        let (before, after) = (run(&original, channels), run(&rewritten, channels));
        assert_eq!(before.0, after.0, "{:?}", case.weight);
        for (a, b) in before.1.iter().zip(&after.1) {
            assert!((a - b).abs() < 1e-5, "{:?}: {a} != {b}", case.weight);
        }
    }
}

#[test]
fn layers_it_cannot_rewrite_are_left_alone() {
    let stride_2 = || ints_attribute("strides", &[2, 2]);
    let weights = || vec![initializer("weight", &[4, 4, 2, 2])];
    let simple =
        |attributes: Vec<Vec<u8>>| model_of(&[layer("y", &attributes)], &weights(), &["y"], 17);

    let mut external = initializer("other", &[1]);
    put_int(&mut external, TENSOR_DATA_LOCATION, EXTERNAL as i64);
    let mut other_domain = layer("y", &[]);
    put_bytes(&mut other_domain.rest, NODE_DOMAIN, b"com.microsoft");
    let mut subgraph = Vec::new();
    put_bytes(&mut subgraph, ATTRIBUTE_NAME, b"then_branch");
    put_bytes(&mut subgraph, ATTRIBUTE_G, b"");
    let branch = Node::new("if", "If", names(&["x"]), names(&["z"]), &[subgraph]);

    let models = [
        ("groups", simple(vec![int_attribute("group", 2)])),
        (
            "dilations",
            simple(vec![ints_attribute("dilations", &[2, 2])]),
        ),
        (
            "output padding",
            simple(vec![stride_2(), ints_attribute("output_padding", &[1, 1])]),
        ),
        (
            "automatic padding",
            simple(vec![string_attribute("auto_pad", "SAME_UPPER")]),
        ),
        (
            "stride smaller than the kernel",
            model_of(
                &[layer("y", &[stride_2()])],
                &[initializer("weight", &[4, 4, 3, 3])],
                &["y"],
                17,
            ),
        ),
        (
            "shared weight",
            model_of(
                &[layer("y", &[]), layer("z", &[])],
                &weights(),
                &["y", "z"],
                17,
            ),
        ),
        (
            "weight that is a graph output",
            model_of(&[layer("y", &[])], &weights(), &["y", "weight"], 17),
        ),
        (
            "external data",
            model_of(
                &[layer("y", &[])],
                &[weights().remove(0), external],
                &["y"],
                17,
            ),
        ),
        (
            "subgraph",
            model_of(&[layer("y", &[]), branch], &weights(), &["y"], 17),
        ),
        (
            "other operator domain",
            model_of(&[other_domain], &weights(), &["y"], 17),
        ),
        (
            "opset without CRD",
            model_of(&[layer("y", &[stride_2()])], &weights(), &["y"], 10),
        ),
    ];
    for (name, model) in models {
        assert!(rewrite(&model, true).unwrap().is_none(), "{name}");
    }
    assert!(
        rewrite(&simple(vec![stride_2()]), false).unwrap().is_none(),
        "stride 2 on the CPU"
    );
    // The same plain layer is rewritten, so the cases above fail for the reason they name.
    assert!(rewrite(&simple(vec![]), true).unwrap().is_some());
    assert!(rewrite(&simple(vec![stride_2()]), true).unwrap().is_some());
}

#[test]
fn leaves_a_layer_alone_when_the_new_tensor_name_is_taken() {
    let square = [ints_attribute("strides", &[2, 2])];
    let weight = initializer("weight", &[2, 3, 2, 2]);
    let other = |output: &str| Node::new("other", "Identity", names(&["x"]), names(&[output]), &[]);
    let model = |output: &str| {
        model_of(
            &[layer("y", &square), other(output)],
            std::slice::from_ref(&weight),
            &["y"],
            17,
        )
    };
    assert!(rewrite(&model("free"), true).unwrap().is_some());
    assert!(
        rewrite(&model("y_before_depth_to_space"), true)
            .unwrap()
            .is_none()
    );
}

#[test]
fn opens_the_original_when_the_rewrite_is_refused() {
    let open = |model: Option<&[u8]>| match model {
        Some(b"good") => Ok("rewritten"),
        Some(_) => Err("refused"),
        None => Ok("original"),
    };
    assert_eq!(or_original(Some(b"good".to_vec()), open), Ok("rewritten"));
    assert_eq!(or_original(Some(b"bad".to_vec()), open), Ok("original"));
    assert_eq!(or_original(None, open), Ok("original"));
    let broken = |_: Option<&[u8]>| Err::<(), _>("missing file");
    assert_eq!(
        or_original(Some(b"bad".to_vec()), broken),
        Err("missing file")
    );
}

/// The three parts of BiRefNet that `foreground` rewrites, as PyTorch exports them: an image cut into
/// 2 × 2 patches ("patches"), and a deformable convolution with 3 × 3 taps ("y"), and a 1 × 1
/// convolution over two joined maps ("joined"). `far` is the
/// distance to the far neighbour, 1 in a real one.
fn foreground_model(far: i64) -> Vec<u8> {
    let (c, h, w, k, out) = (3i64, 6i64, 8i64, 3i64, 4i64);
    let taps = k * k;
    let mut nodes = Vec::new();
    let mut node = |output: &str, op_type: &str, inputs: &[&str], attributes: &[Vec<u8>]| {
        let name = format!("node_{output}");
        let node = Node::new(&name, op_type, names(inputs), names(&[output]), attributes);
        nodes.push(node);
    };
    let int64 = |name: &str, dims: &[i64], values: &[i64]| {
        let mut out = Vec::new();
        for &dim in dims {
            put_int(&mut out, TENSOR_DIMS, dim);
        }
        put_int(&mut out, TENSOR_DATA_TYPE, 7);
        put_bytes(&mut out, TENSOR_NAME, name.as_bytes());
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        put_bytes(&mut out, TENSOR_RAW_DATA, &bytes);
        out
    };
    let ints = |name: &str, values: &[i64]| int64(name, &[values.len() as i64], values);
    let kernel = |size: i64| ints_attribute("kernel_shape", &[size, size]);
    let perm = |order: &[i64]| ints_attribute("perm", order);

    // Patches: columns first, then rows.
    node("image", "Gather", &["x", "zero"], &[]);
    let mut splits = vec![(
        "image".to_string(),
        2,
        vec!["left".to_string(), "right".into()],
    )];
    for column in ["left", "right"] {
        let rows = vec![format!("{column}_0"), format!("{column}_1")];
        splits.push((column.to_string(), 1, rows));
    }
    let mut pieces = Vec::new();
    for (_, _, rows) in &splits[1..] {
        pieces.extend(rows.iter().map(|row| format!("{row}_piece")));
    }

    // Offsets and modulation come from the image, like in the model.
    let conv = [kernel(1), ints_attribute("pads", &[0; 4])];
    node("offsets", "Conv", &["x", "offset_weight"], &conv);
    node("offset", "Reshape", &["offsets", "offset_shape"], &[]);
    node("position", "Add", &["offset", "grid"], &[]);
    node("floor", "Floor", &["position"], &[]);
    node("fraction", "Sub", &["position", "floor"], &[]);
    node("index", "Cast", &["floor"], &[int_attribute("to", 7)]);
    node("padded", "Pad", &["x", "pads"], &[]);
    node("volume", "Reshape", &["padded", "volume_shape"], &[]);
    node(
        "lookup",
        "Transpose",
        &["volume"],
        &[perm(&[0, 1, 3, 4, 2])],
    );
    for (axis, last) in [("0", "last_row"), ("1", "last_column")] {
        let end = if axis == "0" { "i1" } else { "i2" };
        let start = if axis == "0" { "i0" } else { "i1" };
        let near = format!("near{axis}");
        node(&near, "Slice", &["index", start, end, "i3"], &[]);
        node(&format!("beyond{axis}"), "Add", &[&near, "far"], &[]);
        for (from, to) in [(near, "0"), (format!("beyond{axis}"), "1")] {
            let clip = format!("clip{axis}{to}");
            node(&clip, "Clip", &[&from, "zero", last], &[]);
            node(
                &format!("at{axis}{to}"),
                "Reshape",
                &[&clip, "at_shape"],
                &[],
            );
        }
        let share = format!("share{axis}1");
        node(&share, "Slice", &["fraction", start, end, "i3"], &[]);
        node(&format!("share{axis}0"), "Sub", &["one", &share], &[]);
    }
    let mut terms = Vec::new();
    for (row, column) in [("0", "0"), ("1", "1"), ("1", "0"), ("0", "1")] {
        let n = |name: &str| format!("{name}_{row}{column}");
        let at = [format!("at0{row}"), format!("at1{column}")];
        let share = [format!("share0{row}"), format!("share1{column}")];
        node(
            &n("at"),
            "Concat",
            &[&at[0], &at[1]],
            &[int_attribute("axis", 3)],
        );
        let batch = [int_attribute("batch_dims", 2)];
        node(&n("gathered"), "GatherND", &["lookup", &n("at")], &batch);
        node(
            &n("turned"),
            "Transpose",
            &[&n("gathered")],
            &[perm(&[0, 1, 3, 2])],
        );
        node(
            &n("sample"),
            "Reshape",
            &[&n("turned"), "sample_shape"],
            &[],
        );
        node(&n("product"), "Mul", &[&share[0], &share[1]], &[]);
        node(
            &n("factor"),
            "Reshape",
            &[&n("product"), "factor_shape"],
            &[],
        );
        node(&n("term"), "Mul", &[&n("factor"), &n("sample")], &[]);
        terms.push(n("term"));
    }
    let terms: Vec<&str> = terms.iter().map(String::as_str).collect();
    node("sampled", "Sum", &terms, &[]);
    node("strengths", "Conv", &["x", "strength_weight"], &conv);
    node("strength", "Reshape", &["strengths", "factor_shape"], &[]);
    node("modulated", "Mul", &["sampled", "strength"], &[]);
    node("taps", "Reshape", &["modulated", "taps_shape"], &[]);
    node(
        "spread",
        "Transpose",
        &["taps"],
        &[perm(&[0, 1, 4, 2, 5, 3])],
    );
    node("laid_out", "Reshape", &["spread", "layout_shape"], &[]);
    let stride = [kernel(k), ints_attribute("strides", &[k, k])];
    node("y", "Conv", &["laid_out", "weight"], &stride);

    // The end of the model: a half-size map, enlarged and joined with a full-size one.
    let half = [kernel(1), ints_attribute("strides", &[2, 2])];
    node("small", "Conv", &["x", "small_weight"], &half);
    node("small_shape", "Shape", &["small"], &[]);
    node("small_kept", "Slice", &["small_shape", "i0", "i2"], &[]);
    let axis_0 = [int_attribute("axis", 0)];
    node("large_shape", "Concat", &["small_kept", "size"], &axis_0);
    let linear = [
        string_attribute("mode", "linear"),
        string_attribute("coordinate_transformation_mode", "align_corners"),
    ];
    let resize = ["small", "", "", "large_shape"];
    node("large", "Resize", &resize, &linear);
    node("full", "Conv", &["x", "full_weight"], &conv);
    node(
        "both",
        "Concat",
        &["large", "full"],
        &[int_attribute("axis", 1)],
    );
    node(
        "joined",
        "Conv",
        &["both", "both_weight", "both_bias"],
        &conv,
    );

    for (source, axis, outputs) in splits {
        let sizes = if axis == 2 { "halves_w" } else { "halves_h" };
        let split = Node::new(
            &format!("split_{source}"),
            "Split",
            names(&[&source, sizes]),
            outputs.clone(),
            &[int_attribute("axis", axis)],
        );
        nodes.push(split);
        for row in outputs.iter().filter(|_| axis == 1) {
            let piece = format!("{row}_piece");
            let inputs = names(&[row, "i0"]);
            nodes.push(Node::new(
                &piece,
                "Unsqueeze",
                inputs,
                names(&[&piece]),
                &[],
            ));
        }
    }
    let axis = [int_attribute("axis", 1)];
    nodes.push(Node::new(
        "cut",
        "Concat",
        pieces,
        names(&["patches"]),
        &axis,
    ));

    let grid: Vec<f32> = (0..taps * 2 * h * w)
        .map(|i| {
            let (tap, axis, at) = (i / (2 * h * w), i / (h * w) % 2, i % (h * w));
            let (tap, at) = if axis == 0 {
                (tap / k, at / w)
            } else {
                (tap % k, at % w)
            };
            (tap - 1 + at + 1) as f32
        })
        .collect();
    let mut grid_tensor = Vec::new();
    for dim in [1, 1, taps, 2, h, w] {
        put_int(&mut grid_tensor, TENSOR_DIMS, dim);
    }
    put_int(&mut grid_tensor, TENSOR_DATA_TYPE, FLOAT as i64);
    put_bytes(&mut grid_tensor, TENSOR_NAME, b"grid");
    let bytes: Vec<u8> = grid.iter().flat_map(|v| v.to_le_bytes()).collect();
    put_bytes(&mut grid_tensor, TENSOR_RAW_DATA, &bytes);
    let mut one = Vec::new();
    put_int(&mut one, TENSOR_DATA_TYPE, FLOAT as i64);
    put_bytes(&mut one, TENSOR_NAME, b"one");
    put_bytes(&mut one, TENSOR_RAW_DATA, &1f32.to_le_bytes());
    let points = taps * h * w;
    let initializers = [
        grid_tensor,
        one,
        initializer("offset_weight", &[2 * taps, c, 1, 1]),
        initializer("strength_weight", &[taps, c, 1, 1]),
        initializer("weight", &[out, c, k, k]),
        initializer("small_weight", &[5, c, 1, 1]),
        initializer("full_weight", &[2, c, 1, 1]),
        initializer("both_weight", &[3, 7, 1, 1]),
        initializer("both_bias", &[3]),
        ints("size", &[h, w]),
        int64("zero", &[], &[0]),
        int64("far", &[], &[far]),
        int64("last_row", &[], &[h + 1]),
        int64("last_column", &[], &[w + 1]),
        ints("i0", &[0]),
        ints("i1", &[1]),
        ints("i2", &[2]),
        ints("i3", &[3]),
        ints("halves_w", &[w / 2; 2]),
        ints("halves_h", &[h / 2; 2]),
        ints("pads", &[0, 0, 1, 1, 0, 0, 1, 1]),
        ints("offset_shape", &[1, 1, taps, 2, h, w]),
        ints("volume_shape", &[1, 1, c, h + 2, w + 2]),
        ints("at_shape", &[1, 1, points, 1]),
        ints("sample_shape", &[1, 1, c, taps, h, w]),
        ints("factor_shape", &[1, 1, 1, taps, h, w]),
        ints("taps_shape", &[1, c, k, k, h, w]),
        ints("layout_shape", &[1, c, h * k, w * k]),
    ];
    model_of(&nodes, &initializers, &["y", "patches", "joined"], 17)
}

#[test]
fn foreground_layers_compute_the_same_result() {
    let original = foreground_model(1);
    let before = run_on(&original, [1, 3, 6, 8]);
    assert_eq!(before[0].0, [1, 4, 6, 8]);
    assert_eq!(before[1].0, [1, 12, 3, 4]);
    assert_eq!(before[2].0, [1, 3, 6, 8]);
    // All nine taps at once, then in groups of 5 + 4 and one by one.
    let tap = 4 * 3 * 6 * 8;
    for (group_bytes, groups) in [(9 * tap, 1), (5 * tap, 2), (1, 9)] {
        let (rewritten, changed) = rewrite_in_groups(&original, true, group_bytes)
            .unwrap()
            .unwrap();
        assert_eq!(changed, 3);
        let ops = op_types(&rewritten);
        let count = |op: &str| ops.iter().filter(|name| *name == op).count();
        assert_eq!(count("GridSample"), groups);
        for gone in ["GatherND", "Unsqueeze", "Clip"] {
            assert_eq!(count(gone), 0, "{gone}");
        }
        let after = run_on(&rewritten, [1, 3, 6, 8]);
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(a.0, b.0);
            for (a, b) in a.1.iter().zip(&b.1) {
                assert!((a - b).abs() < 1e-5, "{groups} groups: {a} != {b}");
            }
        }
    }
}

#[test]
fn a_foreground_layer_that_is_not_a_deformable_convolution_stays() {
    // The far neighbour is two pixels away: no bilinear sampling. The other two still match.
    let (rewritten, changed) = rewrite(&foreground_model(2), true).unwrap().unwrap();
    assert_eq!(changed, 2);
    let ops = op_types(&rewritten);
    assert!(ops.contains(&"GatherND".to_string()) && !ops.contains(&"GridSample".to_string()));
}
