//! From elhigu's `CyberTimon/RapidRAW#2301`; RapidRoom's additions are listed at the end.
//!
//! Replaces `ConvTranspose` layers with `Conv` layers that compute the same result, because ONNX
//! Runtime runs `Conv` much faster on x86-64 CPUs (NCHWc kernels) and on WebGPU (a tiled matrix
//! multiply). `optimized_model` does this in memory when a model is loaded, only where it was
//! measured to help. The denoise model and the SAM3 image encoder have such layers.
//!
//! One 504×504 denoise tile with the original and the rewritten model ((CI) rows were measured on
//! GitHub Actions runners, DirectML is not tested):
//!
//! ```text
//! Hardware, OS                Runs on  ORT   Original  Rewritten  Used
//! Ryzen AI 9 HX 375, Linux    CPU      1.24  0.84 s    0.72 s     yes
//! Radeon 890M, Linux          WebGPU   1.24  1.72 s    0.35 s     yes
//! Arc 140V, Linux             WebGPU   1.25  1.26 s    0.68 s     yes
//! Xeon 6975P, Linux (CI)      CPU      1.22  1.26 s    0.95 s     yes
//! Core i7-8700B, macOS (CI)   CPU      1.22  2.86 s    2.15 s     yes
//! EPYC 7763, Windows (CI)     CPU      1.22  2.42 s    2.30 s     yes
//! Neoverse-N2, Linux (CI)     CPU      1.22  1.99 s    1.97 s     no
//! Cobalt 100, Windows (CI)    CPU      1.32  2.02 s    2.00 s     no
//! Apple M2 Pro, macOS (CI)    CPU      1.22  2.04 s    2.42 s     no
//! Apple M2 Pro, macOS (CI)    CoreML   1.32  0.45 s    0.44 s     no
//! Core i7-8700B, macOS (CI)   CoreML   1.22  2.08 s    1.86 s     no
//! ```
//!
//! How:
//! - A `ConvTranspose` that doesn't upscale (stride 1) is a `Conv` with the kernel flipped, the
//!   first two weight axes swapped (`ConvTranspose` stores them as input, output channel and
//!   `Conv` as output, input channel) and padding `k - 1 - p`.
//! - A `ConvTranspose` that upscales by its kernel size (stride equal to the kernel, no padding)
//!   turns each input pixel into its own block of output pixels, so it is a 1×1 `Conv` with one
//!   output channel per channel and block position, followed by `DepthToSpace`. This is slower on
//!   CPUs, so it's only used for WebGPU.
//!
//! Every output pixel still gets the same products added together, only in a different order, so
//! the result changes only by float rounding: at most 6e-7 on a denoise tile on the CPU, and not
//! at all on WebGPU. Layers with groups, dilations, output padding, automatic padding or shared
//! weights are left as they are.
//!
//! RapidRoom also leaves alone: models with external data (their files are found next to the model,
//! which a model in memory doesn't have) or with subgraphs (they can use a weight by name), weights
//! that are a graph input or output, layers of other operator domains, and stride-2 layers in
//! models older than opset 11, which introduced `DepthToSpace`'s `CRD` mode. Models are mapped
//! instead of read, so for one without such layers only the graph itself is read, not its weights.
//!
//! BiRefNet (foreground masks) gets two more rewrites, see `rapidroom_foreground_rewrite.rs`.

use anyhow::{Result, anyhow, bail, ensure};
use memmap2::Mmap;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::Path;

#[path = "rapidroom_foreground_rewrite.rs"]
mod foreground;

const MODEL_GRAPH: u32 = 7;
const MODEL_OPSET_IMPORT: u32 = 8;
const OPSET_DOMAIN: u32 = 1;
const OPSET_VERSION: u32 = 2;
const CRD_MODE_OPSET: u64 = 11;
const GRAPH_NODE: u32 = 1;
const GRAPH_INITIALIZER: u32 = 5;
const GRAPH_INPUT: u32 = 11;
const GRAPH_OUTPUT: u32 = 12;
const VALUE_INFO_NAME: u32 = 1;
const NODE_INPUT: u32 = 1;
const NODE_OUTPUT: u32 = 2;
const NODE_NAME: u32 = 3;
const NODE_OP_TYPE: u32 = 4;
const NODE_ATTRIBUTE: u32 = 5;
const NODE_DOMAIN: u32 = 7;
const ATTRIBUTE_NAME: u32 = 1;
const ATTRIBUTE_I: u32 = 3;
const ATTRIBUTE_S: u32 = 4;
const ATTRIBUTE_G: u32 = 6;
const ATTRIBUTE_INTS: u32 = 8;
const ATTRIBUTE_GRAPHS: u32 = 11;
const ATTRIBUTE_TYPE: u32 = 20;
const ATTRIBUTE_TYPE_INT: i64 = 2;
const ATTRIBUTE_TYPE_STRING: i64 = 3;
const ATTRIBUTE_TYPE_INTS: i64 = 7;
const TENSOR_DIMS: u32 = 1;
const TENSOR_DATA_TYPE: u32 = 2;
const TENSOR_NAME: u32 = 8;
const TENSOR_RAW_DATA: u32 = 9;
const TENSOR_DATA_LOCATION: u32 = 14;
const EXTERNAL: u64 = 1;
const FLOAT: u64 = 1;

#[derive(Clone, Copy)]
enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

struct Field<'a> {
    number: u32,
    value: Value<'a>,
    raw: &'a [u8],
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*pos).ok_or_else(|| anyhow!("truncated varint"))?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    bail!("varint is too long")
}

fn fields(buf: &[u8]) -> Result<Vec<Field<'_>>> {
    let mut pos = 0;
    let mut out = Vec::new();
    while pos < buf.len() {
        let start = pos;
        let key = read_varint(buf, &mut pos)?;
        let value = match key & 7 {
            0 => Value::Varint(read_varint(buf, &mut pos)?),
            1 | 5 => {
                pos += if key & 7 == 1 { 8 } else { 4 };
                ensure!(pos <= buf.len(), "truncated fixed-size field");
                Value::Fixed
            }
            2 => {
                let len = read_varint(buf, &mut pos)? as usize;
                let bytes = buf
                    .get(pos..pos + len)
                    .ok_or_else(|| anyhow!("truncated length-delimited field"))?;
                pos += len;
                Value::Bytes(bytes)
            }
            wire_type => bail!("unsupported protobuf wire type {}", wire_type),
        };
        out.push(Field {
            number: (key >> 3) as u32,
            value,
            raw: &buf[start..pos],
        });
    }
    Ok(out)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_bytes(out: &mut Vec<u8>, number: u32, bytes: &[u8]) {
    put_varint(out, u64::from(number) << 3 | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn put_int(out: &mut Vec<u8>, number: u32, value: i64) {
    put_varint(out, u64::from(number) << 3);
    put_varint(out, value as u64);
}

fn bytes_fields<'a>(fields: &[Field<'a>], number: u32) -> impl Iterator<Item = &'a [u8]> {
    fields
        .iter()
        .filter(move |field| field.number == number)
        .filter_map(|field| match field.value {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        })
}

fn string(fields: &[Field], number: u32) -> Result<String> {
    let bytes = bytes_fields(fields, number).next().unwrap_or_default();
    Ok(std::str::from_utf8(bytes)?.to_owned())
}

fn strings(fields: &[Field], number: u32) -> Result<Vec<String>> {
    bytes_fields(fields, number)
        .map(|bytes| Ok(std::str::from_utf8(bytes)?.to_owned()))
        .collect()
}

fn varint(fields: &[Field], number: u32) -> Option<u64> {
    fields
        .iter()
        .filter(|field| field.number == number)
        .find_map(|field| match field.value {
            Value::Varint(value) => Some(value),
            _ => None,
        })
}

fn ints(fields: &[Field], number: u32) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for field in fields.iter().filter(|field| field.number == number) {
        match field.value {
            Value::Varint(value) => out.push(value as i64),
            Value::Bytes(packed) => {
                let mut pos = 0;
                while pos < packed.len() {
                    out.push(read_varint(packed, &mut pos)? as i64);
                }
            }
            Value::Fixed => bail!("unexpected fixed-size integer"),
        }
    }
    Ok(out)
}

enum Attribute {
    Int(i64),
    Ints(Vec<i64>),
    String(Vec<u8>),
    Other,
}

fn int_attribute(name: &str, value: i64) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, ATTRIBUTE_NAME, name.as_bytes());
    put_int(&mut out, ATTRIBUTE_I, value);
    put_int(&mut out, ATTRIBUTE_TYPE, ATTRIBUTE_TYPE_INT);
    out
}

fn ints_attribute(name: &str, values: &[i64]) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, ATTRIBUTE_NAME, name.as_bytes());
    for &value in values {
        put_int(&mut out, ATTRIBUTE_INTS, value);
    }
    put_int(&mut out, ATTRIBUTE_TYPE, ATTRIBUTE_TYPE_INTS);
    out
}

fn string_attribute(name: &str, value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, ATTRIBUTE_NAME, name.as_bytes());
    put_bytes(&mut out, ATTRIBUTE_S, value.as_bytes());
    put_int(&mut out, ATTRIBUTE_TYPE, ATTRIBUTE_TYPE_STRING);
    out
}

struct Node {
    inputs: Vec<String>,
    outputs: Vec<String>,
    op_type: String,
    rest: Vec<u8>,
}

impl Node {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let fields = fields(bytes)?;
        Ok(Self {
            inputs: strings(&fields, NODE_INPUT)?,
            outputs: strings(&fields, NODE_OUTPUT)?,
            op_type: string(&fields, NODE_OP_TYPE)?,
            rest: fields
                .iter()
                .filter(|field| field.number != NODE_INPUT && field.number != NODE_OUTPUT)
                .flat_map(|field| field.raw)
                .copied()
                .collect(),
        })
    }

    fn new(
        name: &str,
        op_type: &str,
        inputs: Vec<String>,
        outputs: Vec<String>,
        attributes: &[Vec<u8>],
    ) -> Self {
        let mut rest = Vec::new();
        put_bytes(&mut rest, NODE_NAME, name.as_bytes());
        put_bytes(&mut rest, NODE_OP_TYPE, op_type.as_bytes());
        for attribute in attributes {
            put_bytes(&mut rest, NODE_ATTRIBUTE, attribute);
        }
        Self {
            inputs,
            outputs,
            op_type: op_type.to_owned(),
            rest,
        }
    }

    fn name(&self) -> Result<String> {
        string(&fields(&self.rest)?, NODE_NAME)
    }

    fn is_conv_transpose(&self) -> Result<bool> {
        Ok(self.op_type == "ConvTranspose"
            && ["", "ai.onnx"].contains(&string(&fields(&self.rest)?, NODE_DOMAIN)?.as_str()))
    }

    fn has_subgraph(&self) -> Result<bool> {
        for attribute in bytes_fields(&fields(&self.rest)?, NODE_ATTRIBUTE) {
            if fields(attribute)?
                .iter()
                .any(|field| [ATTRIBUTE_G, ATTRIBUTE_GRAPHS].contains(&field.number))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn attributes(&self) -> Result<HashMap<String, Attribute>> {
        let fields = fields(&self.rest)?;
        bytes_fields(&fields, NODE_ATTRIBUTE)
            .map(|bytes| {
                let attribute = self::fields(bytes)?;
                let name = string(&attribute, ATTRIBUTE_NAME)?;
                let value = match varint(&attribute, ATTRIBUTE_TYPE).map(|t| t as i64) {
                    Some(ATTRIBUTE_TYPE_INT) => {
                        Attribute::Int(varint(&attribute, ATTRIBUTE_I).unwrap_or(0) as i64)
                    }
                    Some(ATTRIBUTE_TYPE_INTS) => Attribute::Ints(ints(&attribute, ATTRIBUTE_INTS)?),
                    Some(ATTRIBUTE_TYPE_STRING) => Attribute::String(
                        bytes_fields(&attribute, ATTRIBUTE_S)
                            .next()
                            .unwrap_or_default()
                            .to_vec(),
                    ),
                    _ => Attribute::Other,
                };
                Ok((name, value))
            })
            .collect()
    }

    fn encode(&self, out: &mut Vec<u8>) {
        let mut node = Vec::new();
        for input in &self.inputs {
            put_bytes(&mut node, NODE_INPUT, input.as_bytes());
        }
        for output in &self.outputs {
            put_bytes(&mut node, NODE_OUTPUT, output.as_bytes());
        }
        node.extend_from_slice(&self.rest);
        put_bytes(out, GRAPH_NODE, &node);
    }
}

struct Initializer<'a> {
    name: String,
    dims: Vec<i64>,
    data_type: u64,
    raw_data: Option<Cow<'a, [u8]>>,
    external: bool,
    original: &'a [u8],
    other: Vec<u8>,
    changed: bool,
}

impl<'a> Initializer<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let fields = fields(bytes)?;
        Ok(Self {
            name: string(&fields, TENSOR_NAME)?,
            dims: ints(&fields, TENSOR_DIMS)?,
            data_type: varint(&fields, TENSOR_DATA_TYPE).unwrap_or(0),
            raw_data: bytes_fields(&fields, TENSOR_RAW_DATA)
                .next()
                .map(Cow::Borrowed),
            external: varint(&fields, TENSOR_DATA_LOCATION) == Some(EXTERNAL),
            original: bytes,
            other: fields
                .iter()
                .filter(|field| {
                    ![TENSOR_DIMS, TENSOR_DATA_TYPE, TENSOR_RAW_DATA].contains(&field.number)
                })
                .flat_map(|field| field.raw)
                .copied()
                .collect(),
            changed: false,
        })
    }

    fn floats(&self) -> Result<Vec<f32>> {
        ensure!(
            self.data_type == FLOAT,
            "initializer {} is not float32",
            self.name
        );
        let raw = self
            .raw_data
            .as_ref()
            .ok_or_else(|| anyhow!("initializer {} has no raw data", self.name))?;
        let len = self.dims.iter().try_fold(4usize, |len, &dim| {
            len.checked_mul(usize::try_from(dim).ok()?)
        });
        ensure!(
            len == Some(raw.len()),
            "initializer {} has {} bytes for the shape {:?}",
            self.name,
            raw.len(),
            self.dims
        );
        Ok(raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&bytes| f32::from_le_bytes(bytes))
            .collect())
    }

    fn set_floats(&mut self, dims: Vec<i64>, values: &[f32]) {
        self.dims = dims;
        self.raw_data = Some(
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
                .into(),
        );
        self.changed = true;
    }

    fn encode(&self, out: &mut Vec<u8>) {
        if !self.changed {
            put_bytes(out, GRAPH_INITIALIZER, self.original);
            return;
        }
        let mut tensor = self.other.clone();
        for &dim in &self.dims {
            put_int(&mut tensor, TENSOR_DIMS, dim);
        }
        put_int(&mut tensor, TENSOR_DATA_TYPE, self.data_type as i64);
        if let Some(raw) = &self.raw_data {
            put_bytes(&mut tensor, TENSOR_RAW_DATA, raw);
        }
        put_bytes(out, GRAPH_INITIALIZER, &tensor);
    }
}

fn ints_or(attributes: &HashMap<String, Attribute>, name: &str, default: &[i64]) -> Vec<i64> {
    match attributes.get(name) {
        Some(Attribute::Ints(values)) => values.clone(),
        _ => default.to_vec(),
    }
}

fn conv_transpose_as_conv(
    node: &Node,
    initializers: &mut [Initializer],
    index: &HashMap<String, usize>,
    uses: &HashMap<&str, usize>,
    taken: &HashSet<&str>,
    depth_to_space: bool,
) -> Result<Option<Vec<Node>>> {
    let attributes = node.attributes()?;
    let single_use = |name: &str| {
        index
            .get(name)
            .copied()
            .filter(|_| uses.get(name) == Some(&1))
    };
    let Some(weight) = node.inputs.get(1).and_then(|name| single_use(name)) else {
        return Ok(None);
    };
    let [c_in, c_out, kh, kw] = initializers[weight].dims[..] else {
        return Ok(None);
    };
    let (c_in, c_out, kh, kw) = (c_in as usize, c_out as usize, kh as usize, kw as usize);
    let plain = matches!(attributes.get("group"), None | Some(Attribute::Int(1)))
        && ints_or(&attributes, "dilations", &[1, 1]) == [1, 1]
        && ints_or(&attributes, "output_padding", &[0, 0]) == [0, 0]
        && !attributes.contains_key("output_shape")
        && match attributes.get("auto_pad") {
            None => true,
            Some(Attribute::String(mode)) => mode == b"NOTSET",
            Some(_) => false,
        };
    if !plain || initializers[weight].data_type != FLOAT {
        return Ok(None);
    }
    let strides = ints_or(&attributes, "strides", &[1, 1]);
    let pads = ints_or(&attributes, "pads", &[0, 0, 0, 0]);
    let w = initializers[weight].floats()?;
    let name = node.name()?;

    if strides == [1, 1] && pads.len() == 4 {
        let kernel = [kh as i64, kw as i64, kh as i64, kw as i64];
        if pads
            .iter()
            .zip(kernel)
            .any(|(&pad, k)| pad < 0 || pad > k - 1)
        {
            return Ok(None);
        }
        let mut flipped = vec![0.0f32; w.len()];
        for ci in 0..c_in {
            for co in 0..c_out {
                for y in 0..kh {
                    for x in 0..kw {
                        flipped[((co * c_in + ci) * kh + y) * kw + x] =
                            w[((ci * c_out + co) * kh + (kh - 1 - y)) * kw + (kw - 1 - x)];
                    }
                }
            }
        }
        let dims = vec![c_out as i64, c_in as i64, kh as i64, kw as i64];
        initializers[weight].set_floats(dims, &flipped);
        let conv_pads: Vec<i64> = pads
            .iter()
            .zip(kernel)
            .map(|(&pad, k)| k - 1 - pad)
            .collect();
        return Ok(Some(vec![Node::new(
            &name,
            "Conv",
            node.inputs.clone(),
            node.outputs.clone(),
            &[
                ints_attribute("kernel_shape", &[kh as i64, kw as i64]),
                ints_attribute("pads", &conv_pads),
                ints_attribute("strides", &[1, 1]),
            ],
        )]));
    }

    let block = kh;
    if !depth_to_space
        || kh != kw
        || strides != [kh as i64, kw as i64]
        || pads.iter().any(|&pad| pad != 0)
    {
        return Ok(None);
    }
    let Some(spread) = node
        .outputs
        .first()
        .map(|output| format!("{output}_before_depth_to_space"))
        .filter(|spread| !taken.contains(spread.as_str()))
    else {
        return Ok(None);
    };
    let bias = match node.inputs.get(2).filter(|name| !name.is_empty()) {
        Some(name) => match single_use(name) {
            Some(bias) if initializers[bias].data_type == FLOAT => Some(bias),
            _ => return Ok(None),
        },
        None => None,
    };
    let mut pointwise = vec![0.0f32; w.len()];
    for ci in 0..c_in {
        for co in 0..c_out {
            for y in 0..block {
                for x in 0..block {
                    pointwise[((co * block + y) * block + x) * c_in + ci] =
                        w[((ci * c_out + co) * block + y) * block + x];
                }
            }
        }
    }
    let channels = (c_out * block * block) as i64;
    initializers[weight].set_floats(vec![channels, c_in as i64, 1, 1], &pointwise);
    if let Some(bias) = bias {
        let repeated: Vec<f32> = initializers[bias]
            .floats()?
            .into_iter()
            .flat_map(|value| std::iter::repeat_n(value, block * block))
            .collect();
        initializers[bias].set_floats(vec![channels], &repeated);
    }
    Ok(Some(vec![
        Node::new(
            &name,
            "Conv",
            node.inputs.clone(),
            vec![spread.clone()],
            &[ints_attribute("kernel_shape", &[1, 1])],
        ),
        Node::new(
            &format!("{}_depth_to_space", name),
            "DepthToSpace",
            vec![spread],
            node.outputs.clone(),
            &[
                int_attribute("blocksize", block as i64),
                string_attribute("mode", "CRD"),
            ],
        ),
    ]))
}

fn rewrite(model: &[u8], depth_to_space: bool) -> Result<Option<(Vec<u8>, usize)>> {
    rewrite_in_groups(model, depth_to_space, foreground::GROUP_BYTES)
}

fn rewrite_in_groups(
    model: &[u8],
    depth_to_space: bool,
    group_bytes: u64,
) -> Result<Option<(Vec<u8>, usize)>> {
    let model_fields = fields(model)?;
    let graph_bytes = bytes_fields(&model_fields, MODEL_GRAPH)
        .next()
        .ok_or_else(|| anyhow!("model has no graph"))?;
    let graph = fields(graph_bytes)?;

    let parsed = bytes_fields(&graph, GRAPH_NODE)
        .map(Node::parse)
        .collect::<Result<Vec<_>>>()?;
    let mut has_conv_transpose = false;
    for node in &parsed {
        if node.has_subgraph()? {
            return Ok(None);
        }
        has_conv_transpose |= node.is_conv_transpose()?;
    }
    let foreground = foreground::applies(&parsed);
    if !has_conv_transpose && !foreground {
        return Ok(None);
    }
    let mut opset = None;
    for import in bytes_fields(&model_fields, MODEL_OPSET_IMPORT) {
        let import = fields(import)?;
        if ["", "ai.onnx"].contains(&string(&import, OPSET_DOMAIN)?.as_str()) {
            opset = varint(&import, OPSET_VERSION);
        }
    }
    let depth_to_space = depth_to_space && opset.is_some_and(|version| version >= CRD_MODE_OPSET);
    let mut initializers = bytes_fields(&graph, GRAPH_INITIALIZER)
        .map(Initializer::parse)
        .collect::<Result<Vec<_>>>()?;
    if initializers.iter().any(|initializer| initializer.external) {
        return Ok(None);
    }
    let mut boundary = Vec::new();
    for number in [GRAPH_INPUT, GRAPH_OUTPUT] {
        for value in bytes_fields(&graph, number) {
            boundary.push(string(&fields(value)?, VALUE_INFO_NAME)?);
        }
    }
    let index: HashMap<String, usize> = initializers
        .iter()
        .enumerate()
        .map(|(i, initializer)| (initializer.name.clone(), i))
        .collect();

    let mut uses: HashMap<&str, usize> = HashMap::new();
    let inputs = parsed.iter().flat_map(|node| &node.inputs);
    for input in inputs.chain(&boundary) {
        *uses.entry(input.as_str()).or_default() += 1;
    }
    let taken: HashSet<&str> = parsed
        .iter()
        .flat_map(|node| &node.outputs)
        .chain(&boundary)
        .chain(index.keys())
        .map(String::as_str)
        .collect();
    let mut nodes = Vec::with_capacity(parsed.len());
    let mut converted = 0;
    for node in &parsed {
        let replacement = if node.is_conv_transpose()? {
            conv_transpose_as_conv(
                node,
                &mut initializers,
                &index,
                &uses,
                &taken,
                depth_to_space,
            )?
        } else {
            None
        };
        match replacement {
            Some(replacement) => {
                converted += 1;
                nodes.extend(replacement);
            }
            None => nodes.push(Node {
                inputs: node.inputs.clone(),
                outputs: node.outputs.clone(),
                op_type: node.op_type.clone(),
                rest: node.rest.clone(),
            }),
        }
    }

    if foreground {
        let opset = opset.unwrap_or(0) as i64;
        converted += foreground::rewrite(
            &graph,
            (opset, group_bytes),
            &mut nodes,
            &mut initializers,
            &index,
        )?;
    }
    if converted == 0 {
        return Ok(None);
    }

    let mut new_graph = Vec::with_capacity(graph_bytes.len());
    let mut nodes_written = false;
    let mut initializers_written = false;
    for field in &graph {
        match field.number {
            GRAPH_NODE if !nodes_written => {
                nodes.iter().for_each(|node| node.encode(&mut new_graph));
                nodes_written = true;
            }
            GRAPH_INITIALIZER if !initializers_written => {
                initializers
                    .iter()
                    .for_each(|initializer| initializer.encode(&mut new_graph));
                initializers_written = true;
            }
            GRAPH_NODE | GRAPH_INITIALIZER => {}
            _ => new_graph.extend_from_slice(field.raw),
        }
    }

    let mut out = Vec::with_capacity(model.len());
    for field in &model_fields {
        if field.number == MODEL_GRAPH {
            put_bytes(&mut out, MODEL_GRAPH, &new_graph);
        } else {
            out.extend_from_slice(field.raw);
        }
    }
    Ok(Some((out, converted)))
}

/// Opens the rewritten model, or the original (`None`) when there is no rewrite or ONNX Runtime refuses it.
pub fn open_optimized<T, E: std::fmt::Display>(
    model_path: &Path,
    use_gpu: bool,
    open: impl Fn(Option<&[u8]>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    or_original(optimized_model(model_path, use_gpu), open)
}

fn or_original<T, E: std::fmt::Display>(
    model: Option<Vec<u8>>,
    open: impl Fn(Option<&[u8]>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    if let Some(model) = model {
        match open(Some(&model)) {
            Ok(opened) => return Ok(opened),
            Err(e) => log::warn!("Rewritten model not usable, opening the original: {e}"),
        }
    }
    open(None)
}

fn optimized_model(model_path: &Path, use_gpu: bool) -> Option<Vec<u8>> {
    let depth_to_space = match use_gpu {
        false if cfg!(target_arch = "x86_64") => false,
        true if cfg!(target_os = "linux") => true,
        _ => return None,
    };
    // Downloads replace a model by renaming a new file over it, so a mapped file never changes.
    match File::open(model_path)
        .and_then(|file| unsafe { Mmap::map(&file) })
        .map_err(anyhow::Error::from)
        .and_then(|model| rewrite(&model, depth_to_space))
    {
        Ok(Some((model, converted))) => {
            log::info!(
                "Rewrote {} layers of {} to run faster",
                converted,
                model_path.display()
            );
            Some(model)
        }
        Ok(None) => None,
        Err(e) => {
            log::warn!(
                "Could not optimize {}, using it as it is: {}",
                model_path.display(),
                e
            );
            None
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_onnx_rewrite_tests.rs"]
mod tests;
