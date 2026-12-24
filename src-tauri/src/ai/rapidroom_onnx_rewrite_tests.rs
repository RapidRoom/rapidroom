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
    let input = Tensor::from_array(([2, channels, 5, 7], values(2 * channels * 35))).unwrap();
    let mut session = crate::ai::models::session_builder()
        .unwrap()
        .with_intra_threads(1)
        .unwrap()
        .commit_from_memory(model)
        .unwrap();
    let outputs = session.run(ort::inputs![input]).unwrap();
    let (shape, data) = outputs[0].try_extract_tensor::<f32>().unwrap();
    (shape.to_vec(), data.to_vec())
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
