//! Two more rewrites for BiRefNet, the model behind foreground masks, from elhigu's fork
//! (elhigu/RapidRAW@c080ed1c). They let it run on WebGPU at all and make it faster on CPUs too:
//! - Its patch step splits the image into up to 32×32 pieces and concatenates them, more buffers
//!   than a WebGPU shader may use. The same is a `Reshape`, a `Transpose` and a `Reshape`.
//! - Its exported deformable convolutions gather the four neighbours of every sampling point with
//!   `GatherND`, lay the samples out as an image k times larger and run a stride-k `Conv` over it.
//!   The same is a bilinear `GridSample` times the modulation and a `MatMul` with the weights.
//!
//! RapidRoom's addition: the sampling points ("taps") are done in groups that need at most
//! [`GROUP_BYTES`] per buffer. All 49 taps of the largest layer at once are three buffers of 784 MB.
//! And a 1×1 `Conv` over joined tensors (up to 480 MB) becomes a sum of one `Conv` per tensor.
use super::*;

const VALUE_INFO_TYPE: u32 = 2;
const TYPE_TENSOR: u32 = 1;
const TENSOR_TYPE_SHAPE: u32 = 2;
const SHAPE_DIM: u32 = 1;
const ATTRIBUTE_T: u32 = 5;
const ATTRIBUTE_TYPE_TENSOR: i64 = 4;
const TENSOR_INT64_DATA: u32 = 7;
const INT64: u64 = 7;
/// The WebGPU plugin reuses a buffer of this size at once; larger ones pile up until it has sent
/// its work to the GPU.
pub(super) const GROUP_BYTES: u64 = 128 << 20;

impl Node {
    fn int(&self, name: &str) -> Result<Option<i64>> {
        Ok(match self.attributes()?.remove(name) {
            Some(Attribute::Int(value)) => Some(value),
            _ => None,
        })
    }

    fn ints(&self, name: &str) -> Result<Option<Vec<i64>>> {
        Ok(match self.attributes()?.remove(name) {
            Some(Attribute::Ints(values)) => Some(values),
            _ => None,
        })
    }
}

fn input(node: &Node, i: usize) -> &str {
    node.inputs.get(i).map_or("", String::as_str)
}

fn constant(name: &str, dims: &[i64], data_type: u64, raw: &[u8]) -> Node {
    let mut tensor = Vec::new();
    for &dim in dims {
        put_int(&mut tensor, TENSOR_DIMS, dim);
    }
    put_int(&mut tensor, TENSOR_DATA_TYPE, data_type as i64);
    put_bytes(&mut tensor, TENSOR_RAW_DATA, raw);
    let mut value = Vec::new();
    put_bytes(&mut value, ATTRIBUTE_NAME, b"value");
    put_bytes(&mut value, ATTRIBUTE_T, &tensor);
    put_int(&mut value, ATTRIBUTE_TYPE, ATTRIBUTE_TYPE_TENSOR);
    Node::new(
        name,
        "Constant",
        Vec::new(),
        vec![name.to_owned()],
        &[value],
    )
}

fn int64_constant(name: &str, values: &[i64]) -> Node {
    let raw: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    constant(name, &[values.len() as i64], INT64, &raw)
}

fn float_constant(name: &str, dims: &[i64], values: &[f32]) -> Node {
    let raw: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    constant(name, dims, FLOAT, &raw)
}

fn op(name: &str, op_type: &str, inputs: &[&str], attributes: &[Vec<u8>]) -> Node {
    let inputs = inputs.iter().map(|&input| input.to_owned()).collect();
    Node::new(name, op_type, inputs, vec![name.to_owned()], attributes)
}

struct Graph<'a> {
    nodes: &'a [Node],
    producers: HashMap<&'a str, usize>,
    uses: HashMap<&'a str, usize>,
    initializers: &'a [Initializer<'a>],
    index: &'a HashMap<String, usize>,
    ranks: &'a HashMap<String, usize>,
}

impl<'a> Graph<'a> {
    fn new(
        nodes: &'a [Node],
        initializers: &'a [Initializer<'a>],
        index: &'a HashMap<String, usize>,
        ranks: &'a HashMap<String, usize>,
    ) -> Self {
        let mut producers = HashMap::new();
        let mut uses = HashMap::new();
        for (i, node) in nodes.iter().enumerate() {
            for output in &node.outputs {
                producers.insert(output.as_str(), i);
            }
            for input in &node.inputs {
                *uses.entry(input.as_str()).or_default() += 1;
            }
        }
        Self {
            nodes,
            producers,
            uses,
            initializers,
            index,
            ranks,
        }
    }

    fn node(&self, name: &str, op_type: &str) -> Option<&'a Node> {
        let node = &self.nodes[*self.producers.get(name)?];
        (node.op_type == op_type).then_some(node)
    }

    fn producer(&self, node: &Node, i: usize, op_type: &str) -> Result<&'a Node> {
        let name = input(node, i);
        self.node(name, op_type)
            .ok_or_else(|| anyhow!("{} does not come from {}", name, op_type))
    }

    fn tensor(&self, name: &str) -> Result<Vec<Field<'a>>> {
        if let Some(&i) = self.index.get(name) {
            return fields(self.initializers[i].original);
        }
        let node = self
            .node(name, "Constant")
            .ok_or_else(|| anyhow!("{} is not a constant", name))?;
        for attribute in bytes_fields(&fields(&node.rest)?, NODE_ATTRIBUTE) {
            let attribute = fields(attribute)?;
            if string(&attribute, ATTRIBUTE_NAME)? == "value"
                && let Some(tensor) = bytes_fields(&attribute, ATTRIBUTE_T).next()
            {
                return fields(tensor);
            }
        }
        bail!("{} has no constant value", name)
    }

    fn dims(&self, name: &str) -> Result<(Vec<i64>, u64)> {
        let tensor = self.tensor(name)?;
        Ok((
            ints(&tensor, TENSOR_DIMS)?,
            varint(&tensor, TENSOR_DATA_TYPE).unwrap_or(0),
        ))
    }

    fn values(&self, name: &str) -> Result<Vec<i64>> {
        let tensor = self.tensor(name)?;
        ensure!(
            varint(&tensor, TENSOR_DATA_TYPE) == Some(INT64),
            "{} is not int64",
            name
        );
        Ok(match bytes_fields(&tensor, TENSOR_RAW_DATA).next() {
            Some(raw) => raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&bytes| i64::from_le_bytes(bytes))
                .collect(),
            None => ints(&tensor, TENSOR_INT64_DATA)?,
        })
    }

    fn rank(&self, name: &str) -> Option<usize> {
        if let Some(&rank) = self.ranks.get(name) {
            return Some(rank);
        }
        let gather = self.node(name, "Gather")?;
        let scalar_index = self.dims(input(gather, 1)).ok()?.0.is_empty();
        let rank = self.rank(input(gather, 0))?;
        (scalar_index && rank > 0).then(|| rank - 1)
    }

    fn equal_split(&self, split: &Node, axis: i64, rank: usize) -> Result<i64> {
        let sizes = self.values(input(split, 1))?;
        ensure!(
            split.int("axis")?.unwrap_or(0).rem_euclid(rank as i64) == axis
                && sizes.len() == split.outputs.len()
                && sizes.iter().all(|&size| size == sizes[0] && size > 0),
            "{} does not split axis {} evenly",
            split.name()?,
            axis
        );
        Ok(sizes[0])
    }
}

/// A Concat of patches cut out of a 3-D tensor by a Split per row and column.
fn patches_as_transpose(graph: &Graph, concat: &Node) -> Result<Option<Vec<Node>>> {
    let mut pieces = Vec::with_capacity(concat.inputs.len());
    for piece in &concat.inputs {
        let Some(unsqueeze) = graph.node(piece, "Unsqueeze") else {
            return Ok(None);
        };
        let Some(row_split) = graph.node(input(unsqueeze, 0), "Split") else {
            return Ok(None);
        };
        pieces.push((unsqueeze, row_split));
    }
    if pieces.len() < 2 || concat.int("axis")? != Some(1) {
        return Ok(None);
    }

    let column_split = graph.producer(pieces[0].1, 0, "Split")?;
    let image = input(column_split, 0);
    ensure!(
        graph.rank(image) == Some(3),
        "{} is not a 3-D tensor",
        image
    );
    let width = graph.equal_split(column_split, 2, 3)?;
    let (columns, rows) = (column_split.outputs.len(), pieces[0].1.outputs.len());
    let height = graph.equal_split(pieces[0].1, 1, 3)?;
    let mut order = Vec::with_capacity(pieces.len());
    for (unsqueeze, row_split) in &pieces {
        let column = column_split
            .outputs
            .iter()
            .position(|output| output == input(row_split, 0));
        let row = row_split
            .outputs
            .iter()
            .position(|output| output == input(unsqueeze, 0));
        ensure!(
            graph.values(input(unsqueeze, 1))? == [0]
                && row_split.outputs.len() == rows
                && graph.equal_split(row_split, 1, 3)? == height,
            "{} is not a patch",
            unsqueeze.name()?
        );
        order.push(column.zip(row));
    }
    let column_major = (0..columns).flat_map(|column| (0..rows).map(move |row| (column, row)));
    let row_major = (0..rows).flat_map(|row| (0..columns).map(move |column| (column, row)));
    let perm = if order.iter().copied().eq(column_major.map(Some)) {
        [3, 1, 0, 2, 4]
    } else if order.iter().copied().eq(row_major.map(Some)) {
        [1, 3, 0, 2, 4]
    } else {
        bail!("patches are not in row or column order");
    };

    let name = |suffix: &str| format!("{}_{}", concat.outputs[0], suffix);
    let (grid_shape, grid, patches) = (name("grid_shape"), name("grid"), name("patches"));
    let patches_shape = name("patches_shape");
    let (rows, columns) = (rows as i64, columns as i64);
    let mut reshape = op(
        &name("reshape"),
        "Reshape",
        &[&patches, &patches_shape],
        &[],
    );
    reshape.outputs = concat.outputs.clone();
    Ok(Some(vec![
        int64_constant(&grid_shape, &[-1, rows, height, columns, width]),
        op(&grid, "Reshape", &[image, &grid_shape], &[]),
        op(
            &patches,
            "Transpose",
            &[&grid],
            &[ints_attribute("perm", &perm)],
        ),
        int64_constant(&patches_shape, &[1, -1, height, width]),
        reshape,
    ]))
}

/// The row (axis 0) or column (axis 1) index a deformable convolution gathers from: a Clip of the
/// floored sampling position, plus one for the far neighbour. Returns the Floor and whether it's
/// the far neighbour.
fn gather_index<'a>(
    graph: &Graph<'a>,
    index: &str,
    axis: i64,
    padded_size: i64,
) -> Result<(&'a Node, bool)> {
    let clip = graph
        .node(index, "Reshape")
        .and_then(|reshape| graph.node(input(reshape, 0), "Clip"))
        .ok_or_else(|| anyhow!("{} is not a clipped index", index))?;
    ensure!(
        graph.values(input(clip, 1))? == [0] && graph.values(input(clip, 2))? == [padded_size - 1],
        "{} clips to an unexpected range",
        clip.name()?
    );
    let (slice, far) = match graph.node(input(clip, 0), "Add") {
        Some(add) => {
            let (slice, one) = match graph.node(input(add, 0), "Slice") {
                Some(slice) => (slice, input(add, 1)),
                None => (graph.producer(add, 1, "Slice")?, input(add, 0)),
            };
            ensure!(
                graph.values(one)? == [1],
                "{} does not add one",
                add.name()?
            );
            (slice, true)
        }
        None => (graph.producer(clip, 0, "Slice")?, false),
    };
    ensure!(
        graph.values(input(slice, 1))? == [axis]
            && graph.values(input(slice, 2))? == [axis + 1]
            && graph.values(input(slice, 3))? == [3],
        "{} slices an unexpected coordinate",
        slice.name()?
    );
    let cast = graph.producer(slice, 0, "Cast")?;
    Ok((graph.producer(cast, 0, "Floor")?, far))
}

/// The stride-k Conv of an exported deformable convolution. GridSample's zero padding stands for
/// the zero border that the gathered indices are clipped into.
fn deformable_conv_as_grid_sample(
    graph: &Graph,
    conv: &Node,
    (opset, group_bytes): (i64, u64),
    regrouped: &mut Vec<Regrouped>,
) -> Result<Option<Vec<Node>>> {
    let Some(spread) = graph
        .node(input(conv, 0), "Reshape")
        .and_then(|reshape| graph.node(input(reshape, 0), "Transpose"))
    else {
        return Ok(None);
    };
    if spread.ints("perm")?.as_deref() != Some(&[0, 1, 4, 2, 5, 3]) {
        return Ok(None);
    }

    let kernel = conv.ints("kernel_shape")?.unwrap_or_default();
    let [kh, kw] = kernel[..] else {
        bail!("{} is not a 2-D convolution", conv.name()?);
    };
    let weight_name = input(conv, 1);
    let weight = graph
        .index
        .get(weight_name)
        .copied()
        .filter(|_| graph.uses.get(weight_name) == Some(&1));
    let weight_dims = weight.map(|weight| &graph.initializers[weight].dims[..]);
    let (Some(weight), Some(&[o, c, ..])) = (weight, weight_dims) else {
        bail!("{} has shared or computed weights", conv.name()?);
    };
    ensure!(
        conv.ints("strides")?.as_ref() == Some(&kernel)
            && conv.int("group")?.unwrap_or(1) == 1
            && conv.ints("dilations")?.is_none_or(|d| d == [1, 1])
            && conv.ints("pads")?.is_none_or(|p| p.iter().all(|&p| p == 0))
            && conv.inputs.len() == 2
            && weight_dims == Some(&[o, c, kh, kw])
            && graph.initializers[weight].data_type == FLOAT
            && opset >= 16,
        "{} is not a plain stride-k convolution",
        conv.name()?
    );
    let k = kh * kw;
    let taps = graph.producer(spread, 0, "Reshape")?;
    let [1, tc, tkh, tkw, h, w] = graph.values(input(taps, 1))?[..] else {
        bail!("{} has an unexpected shape", taps.name()?);
    };
    let layout = graph.producer(conv, 0, "Reshape")?;
    ensure!(
        [tc, tkh, tkw] == [c, kh, kw] && graph.values(input(layout, 1))? == [1, c, h * kh, w * kw],
        "{} has an unexpected shape",
        layout.name()?
    );
    let modulated = graph.producer(taps, 0, "Mul")?;
    let (sum, modulator) = match graph.node(input(modulated, 0), "Sum") {
        Some(sum) => (sum, graph.producer(modulated, 1, "Reshape")?),
        None => (
            graph.producer(modulated, 1, "Sum")?,
            graph.producer(modulated, 0, "Reshape")?,
        ),
    };
    ensure!(
        graph.values(input(modulator, 1))? == [1, 1, 1, k, h, w] && sum.inputs.len() == 4,
        "{} is not a modulated sum of four neighbours",
        modulated.name()?
    );

    let mut pad = None;
    let mut floor = None;
    let mut neighbours = Vec::with_capacity(4);
    for term in &sum.inputs {
        let term = graph
            .node(term, "Mul")
            .ok_or_else(|| anyhow!("{} is not a weighted sample", term))?;
        let gather = term
            .inputs
            .iter()
            .find_map(|factor| {
                let samples = graph.node(factor, "Reshape")?;
                let samples = graph.node(input(samples, 0), "Transpose")?;
                graph.node(input(samples, 0), "GatherND")
            })
            .ok_or_else(|| {
                anyhow!(
                    "{} does not gather samples",
                    term.name().unwrap_or_default()
                )
            })?;
        let image = graph.producer(gather, 0, "Transpose")?;
        let padded = graph.producer(image, 0, "Reshape")?;
        let [1, 1, pc, hp, wp] = graph.values(input(padded, 1))?[..] else {
            bail!("{} has an unexpected shape", padded.name()?);
        };
        let padding = graph.producer(padded, 0, "Pad")?;
        let indices = graph.producer(gather, 1, "Concat")?;
        ensure!(
            gather.int("batch_dims")? == Some(2)
                && image.ints("perm")?.as_deref() == Some(&[0, 1, 3, 4, 2])
                && pc == c
                && indices.inputs.len() == 2,
            "{} is not a neighbour lookup",
            gather.name()?
        );
        let (row_floor, far_row) = gather_index(graph, input(indices, 0), 0, hp)?;
        let (column_floor, far_column) = gather_index(graph, input(indices, 1), 1, wp)?;
        let (first, first_hp, first_wp) = *pad.get_or_insert((padding, hp, wp));
        let first_floor = *floor.get_or_insert(row_floor);
        ensure!(
            std::ptr::eq(first, padding)
                && (first_hp, first_wp) == (hp, wp)
                && std::ptr::eq(first_floor, row_floor)
                && std::ptr::eq(row_floor, column_floor),
            "{} samples another input or position",
            gather.name()?
        );
        neighbours.push((far_row, far_column));
    }
    neighbours.sort();
    ensure!(
        neighbours == [(false, false), (false, true), (true, false), (true, true)],
        "{} does not sum the four neighbours",
        sum.name()?
    );

    let (Some((padding, hp, wp)), Some(floor)) = (pad, floor) else {
        bail!("no neighbours");
    };
    let pads = graph.values(input(padding, 1))?;
    let p = pads.get(2).copied().unwrap_or(0);
    let (height, width) = (hp - 2 * p, wp - 2 * p);
    let zeros = match padding.attributes()?.remove("mode") {
        None => true,
        Some(Attribute::String(mode)) => mode == b"constant",
        Some(_) => false,
    };
    ensure!(
        zeros
            && padding.inputs.len() == 2
            && pads == [0, 0, p, p, 0, 0, p, p]
            && p >= 1
            && height > 1
            && width > 1,
        "{} is not a zero padding",
        padding.name()?
    );
    let positions = input(floor, 0);
    let offset = graph
        .node(positions, "Add")
        .ok_or_else(|| anyhow!("{} is not a sampling grid plus offsets", positions))?;
    ensure!(
        offset.inputs.iter().any(|name| graph
            .dims(name)
            .is_ok_and(|dims| dims == (vec![1, 1, k, 2, h, w], FLOAT))),
        "{} is not a sampling grid plus offsets",
        offset.name()?
    );

    // GridSample with align_corners maps -1 and 1 to the first and last pixel of the unpadded input.
    let (sy, sx) = (2.0 / (height - 1) as f64, 2.0 / (width - 1) as f64);
    let scale = [sy as f32, sx as f32];
    let shift = [
        (-(p as f64) * sy - 1.0) as f32,
        (-(p as f64) * sx - 1.0) as f32,
    ];
    let mode = if opset >= 20 { "linear" } else { "bilinear" };
    let n = |suffix: &str| format!("{}_{}", conv.outputs[0], suffix);
    let hw = h * w;
    let mut nodes = vec![
        int64_constant(&n("positions_shape"), &[k, 2, hw]),
        op(
            &n("positions"),
            "Reshape",
            &[positions, &n("positions_shape")],
            &[],
        ),
        float_constant(&n("scale"), &[1, 2, 1], &scale),
        op(&n("scaled"), "Mul", &[&n("positions"), &n("scale")], &[]),
        float_constant(&n("shift"), &[1, 2, 1], &shift),
        op(&n("normalized"), "Add", &[&n("scaled"), &n("shift")], &[]),
        int64_constant(&n("xy"), &[1, 0]),
        op(
            &n("swapped"),
            "Gather",
            &[&n("normalized"), &n("xy")],
            &[int_attribute("axis", 1)],
        ),
        op(
            &n("transposed"),
            "Transpose",
            &[&n("swapped")],
            &[ints_attribute("perm", &[0, 2, 1])],
        ),
        int64_constant(&n("grid_shape"), &[1, k, hw, 2]),
        op(
            &n("grid"),
            "Reshape",
            &[&n("transposed"), &n("grid_shape")],
            &[],
        ),
        int64_constant(&n("modulator_shape"), &[1, 1, k, hw]),
        op(
            &n("modulator"),
            "Reshape",
            &[input(modulator, 0), &n("modulator_shape")],
            &[],
        ),
    ];
    let bytes = 4 * c.unsigned_abs() * k.unsigned_abs() * hw.unsigned_abs();
    let groups = bytes.div_ceil(group_bytes).clamp(1, k.unsigned_abs()) as i64;
    let taps: Vec<i64> = (0..groups)
        .map(|group| k / groups + i64::from(group < k % groups))
        .collect();
    let part = |suffix: &str, group: usize| n(&format!("{suffix}_{group}"));
    if groups > 1 {
        nodes.push(int64_constant(&n("taps"), &taps));
        for (name, axis) in [("grid", 1), ("modulator", 2)] {
            let mut split = op(
                &n(&format!("{name}_split")),
                "Split",
                &[&n(name), &n("taps")],
                &[int_attribute("axis", axis)],
            );
            split.outputs = (0..taps.len()).map(|group| part(name, group)).collect();
            nodes.push(split);
        }
    }
    let mut weights = Vec::with_capacity(taps.len());
    let mut sum: Option<String> = None;
    for (group, &taps) in taps.iter().enumerate() {
        let (grid, modulator) = if groups > 1 {
            (part("grid", group), part("modulator", group))
        } else {
            (n("grid"), n("modulator"))
        };
        let weight = match group {
            0 => weight_name.to_owned(),
            _ => part("weight", group),
        };
        let product = part("product", group);
        nodes.extend([
            op(
                &part("samples", group),
                "GridSample",
                &[input(padding, 0), &grid],
                &[
                    string_attribute("mode", mode),
                    string_attribute("padding_mode", "zeros"),
                    int_attribute("align_corners", 1),
                ],
            ),
            op(
                &part("modulated", group),
                "Mul",
                &[&part("samples", group), &modulator],
                &[],
            ),
            int64_constant(&part("columns_shape", group), &[1, c * taps, hw]),
            op(
                &part("columns", group),
                "Reshape",
                &[&part("modulated", group), &part("columns_shape", group)],
                &[],
            ),
            op(&product, "MatMul", &[&weight, &part("columns", group)], &[]),
        ]);
        sum = Some(match sum {
            Some(sum) => {
                let total = part("sum", group);
                nodes.push(op(&total, "Add", &[&sum, &product], &[]));
                total
            }
            None => product,
        });
        weights.push((weight, taps));
    }
    let mut output = op(
        &n("output"),
        "Reshape",
        &[&sum.unwrap_or_default(), &n("output_shape")],
        &[],
    );
    output.outputs = conv.outputs.clone();
    nodes.extend([int64_constant(&n("output_shape"), &[1, o, h, w]), output]);
    regrouped.push(Regrouped {
        initializer: weight,
        shape: [o, c, k],
        kernel: &[],
        groups: weights,
    });
    Ok(Some(nodes))
}

/// The number of channels, as far as the layer that made the tensor tells.
fn channels(graph: &Graph, name: &str) -> Option<i64> {
    let node = &graph.nodes[*graph.producers.get(name)?];
    match node.op_type.as_str() {
        "Relu" | "Resize" => channels(graph, input(node, 0)),
        "BatchNormalization" | "Conv" => graph.dims(input(node, 1)).ok()?.0.first().copied(),
        _ => None,
    }
}

/// The linear `Resize` a tensor comes from, and the name of its new height and width.
fn enlargement<'a>(graph: &Graph<'a>, name: &str) -> Result<Option<(&'a Node, &'a str)>> {
    let Some(resize) = graph.node(name, "Resize") else {
        return Ok(None);
    };
    let linear = matches!(
        resize.attributes()?.get("mode"),
        Some(Attribute::String(mode)) if mode == b"linear"
    );
    let plain = linear
        && graph.uses.get(name) == Some(&1)
        && input(resize, 1).is_empty()
        && input(resize, 2).is_empty();
    Ok(graph
        .node(input(resize, 3), "Concat")
        .filter(|shape| plain && shape.inputs.len() == 2)
        .map(|shape| shape.inputs[1].as_str())
        .filter(|size| graph.values(size).is_ok_and(|size| size.len() == 2))
        .map(|size| (resize, size)))
}

/// A 1×1 `Conv` over several joined tensors is the sum of one `Conv` per tensor, without the joined
/// copy. A tensor that was enlarged first is now enlarged after its `Conv`, when it has fewer
/// channels: both steps are linear.
fn joined_conv_as_sum(
    graph: &Graph,
    conv: &Node,
    regrouped: &mut Vec<Regrouped>,
) -> Result<Option<Vec<Node>>> {
    let weight_name = input(conv, 1);
    let (Some(join), Some(&weight)) = (
        graph.node(input(conv, 0), "Concat"),
        graph.index.get(weight_name),
    ) else {
        return Ok(None);
    };
    let [o, total, 1, 1] = graph.initializers[weight].dims[..] else {
        return Ok(None);
    };
    let parts: Option<Vec<i64>> = join
        .inputs
        .iter()
        .map(|part| channels(graph, part))
        .collect();
    let Some(parts) = parts.filter(|parts| parts.len() > 1 && parts.iter().sum::<i64>() == total)
    else {
        return Ok(None);
    };
    let all = |name: &str, value: i64| {
        let values = conv.ints(name)?;
        Ok::<_, anyhow::Error>(values.is_none_or(|v| v.iter().all(|&v| v == value)))
    };
    if join.int("axis")? != Some(1)
        || graph.uses.get(input(conv, 0)) != Some(&1)
        || graph.uses.get(weight_name) != Some(&1)
        || graph.initializers[weight].data_type != FLOAT
        || conv.int("group")?.unwrap_or(1) != 1
        || !all("strides", 1)?
        || !all("pads", 0)?
    {
        return Ok(None);
    }

    let n = |suffix: &str, part: usize| format!("{}_{suffix}_{part}", conv.outputs[0]);
    let mut nodes = Vec::new();
    let mut weights = Vec::with_capacity(parts.len());
    let mut sum: Option<String> = None;
    for (i, (part, &channels)) in join.inputs.iter().zip(&parts).enumerate() {
        let last = i + 1 == parts.len();
        let weight = match i {
            0 => weight_name.to_owned(),
            _ => n("weight", i),
        };
        let enlarged = enlargement(graph, part)?;
        let source = enlarged.map_or(part.as_str(), |(resize, _)| input(resize, 0));
        let mut inputs = vec![source, &weight];
        if last && conv.inputs.len() > 2 {
            inputs.push(input(conv, 2));
        }
        let mut result = n("part", i);
        let kernel = [ints_attribute("kernel_shape", &[1, 1])];
        nodes.push(op(&result, "Conv", &inputs, &kernel));
        if let Some((resize, size)) = enlarged {
            let (kept, shape) = (n("kept_shape", i), n("shape", i));
            let first_two = [int_attribute("start", 0), int_attribute("end", 2)];
            nodes.push(op(&kept, "Shape", &[&result], &first_two));
            let axis = [int_attribute("axis", 0)];
            nodes.push(op(&shape, "Concat", &[&kept, size], &axis));
            nodes.push(Node {
                inputs: vec![result, String::new(), String::new(), shape],
                outputs: vec![n("enlarged", i)],
                op_type: resize.op_type.clone(),
                rest: resize.rest.clone(),
            });
            result = n("enlarged", i);
        }
        sum = Some(match sum {
            Some(sum) => {
                let mut add = op(&n("sum", i), "Add", &[&sum, &result], &[]);
                if last {
                    add.outputs = conv.outputs.clone();
                }
                nodes.push(add);
                n("sum", i)
            }
            None => result,
        });
        weights.push((weight, channels));
    }
    regrouped.push(Regrouped {
        initializer: weight,
        shape: [o, 1, total],
        kernel: &[1, 1],
        groups: weights,
    });
    Ok(Some(nodes))
}

/// The weights of a convolution, from (outputs, channels, taps) to one matrix (outputs, channels ×
/// taps) per group of taps.
struct Regrouped {
    initializer: usize,
    shape: [i64; 3],
    /// Dimensions that follow, for weights that stay those of a `Conv`.
    kernel: &'static [i64],
    groups: Vec<(String, i64)>,
}

impl Regrouped {
    fn apply(self, initializers: &mut Vec<Initializer>) -> Result<()> {
        let [o, c, k] = self.shape;
        if self.groups.len() == 1 {
            initializers[self.initializer].dims = vec![o, c * k];
            initializers[self.initializer].changed = true;
            return Ok(());
        }
        let values = initializers[self.initializer].floats()?;
        let mut first = 0;
        for (group, (name, taps)) in self.groups.into_iter().enumerate() {
            let columns: Vec<f32> = values
                .chunks(k as usize)
                .flat_map(|row| &row[first..first + taps as usize])
                .copied()
                .collect();
            first += taps as usize;
            let dims = [&[o, c * taps], self.kernel].concat();
            if group == 0 {
                initializers[self.initializer].set_floats(dims, &columns);
            } else {
                let mut other = Vec::new();
                put_bytes(&mut other, TENSOR_NAME, name.as_bytes());
                let mut added = Initializer {
                    name,
                    dims: Vec::new(),
                    data_type: FLOAT,
                    raw_data: None,
                    external: false,
                    original: &[],
                    other,
                    changed: true,
                };
                added.set_floats(dims, &columns);
                initializers.push(added);
            }
        }
        Ok(())
    }
}

fn remove_dead_nodes(nodes: &mut Vec<Node>, outputs: &[String]) {
    let mut keep = vec![false; nodes.len()];
    let mut live: HashSet<&str> = outputs.iter().map(String::as_str).collect();
    for (i, node) in nodes.iter().enumerate().rev() {
        if node
            .outputs
            .iter()
            .any(|output| live.contains(output.as_str()))
        {
            keep[i] = true;
            live.extend(node.inputs.iter().map(String::as_str));
        }
    }
    let mut keep = keep.into_iter();
    nodes.retain(|_| keep.next().unwrap_or(true));
}

fn input_ranks(graph: &[Field]) -> Result<HashMap<String, usize>> {
    let mut ranks = HashMap::new();
    for value in bytes_fields(graph, GRAPH_INPUT) {
        let value = fields(value)?;
        let shape = bytes_fields(&value, VALUE_INFO_TYPE)
            .next()
            .map(fields)
            .transpose()?
            .and_then(|kind| bytes_fields(&kind, TYPE_TENSOR).next())
            .map(fields)
            .transpose()?
            .and_then(|tensor| bytes_fields(&tensor, TENSOR_TYPE_SHAPE).next());
        if let Some(shape) = shape {
            let rank = bytes_fields(&fields(shape)?, SHAPE_DIM).count();
            ranks.insert(string(&value, VALUE_INFO_NAME)?, rank);
        }
    }
    Ok(ranks)
}

/// Only models with a `GatherND` can have such deformable convolutions.
pub(super) fn applies(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| node.op_type == "GatherND")
}

/// Rewrites what matches exactly, leaves the rest as it is, and returns how many places changed.
pub(super) fn rewrite(
    graph_fields: &[Field],
    (opset, group_bytes): (i64, u64),
    nodes: &mut Vec<Node>,
    initializers: &mut Vec<Initializer>,
    index: &HashMap<String, usize>,
) -> Result<usize> {
    let ranks = input_ranks(graph_fields)?;
    let mut replacements = HashMap::new();
    let mut regrouped = Vec::new();
    {
        let graph = Graph::new(nodes, initializers, index, &ranks);
        for (i, node) in nodes.iter().enumerate() {
            let replacement = match node.op_type.as_str() {
                "Concat" => patches_as_transpose(&graph, node),
                "Conv" => match joined_conv_as_sum(&graph, node, &mut regrouped) {
                    Ok(None) => deformable_conv_as_grid_sample(
                        &graph,
                        node,
                        (opset, group_bytes),
                        &mut regrouped,
                    ),
                    replacement => replacement,
                },
                _ => continue,
            };
            match replacement {
                Ok(Some(replacement)) => {
                    replacements.insert(i, replacement);
                }
                Ok(None) => {}
                Err(e) => log::warn!("Left {} as it is: {}", node.op_type, e),
            }
        }
    }
    let changed = replacements.len();
    if changed == 0 {
        return Ok(0);
    }
    for weights in regrouped {
        weights.apply(initializers)?;
    }
    *nodes = std::mem::take(nodes)
        .into_iter()
        .enumerate()
        .flat_map(|(i, node)| replacements.remove(&i).unwrap_or_else(|| vec![node]))
        .collect();
    let outputs = bytes_fields(graph_fields, GRAPH_OUTPUT)
        .map(|value| string(&fields(value)?, VALUE_INFO_NAME))
        .collect::<Result<Vec<_>>>()?;
    remove_dead_nodes(nodes, &outputs);
    Ok(changed)
}
