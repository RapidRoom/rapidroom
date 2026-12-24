//! A loaded raw denoise model: normally an ONNX Runtime session, or OpenVINO called directly on a
//! processor that ONNX Runtime's OpenVINO plugin does not support (#858).
use crate::ai::denoising::DenoiseJob;
use anyhow::{Result, ensure};
use ort::session::{RunOptions, Session};
use ort::value::{PrimitiveTensorElementType, Tensor};
use std::fmt::Debug;

pub enum DenoiseSession {
    OnnxRuntime(Session),
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    OpenVino(crate::ai::rapidroom_openvino_direct::Session),
}

impl DenoiseSession {
    /// Runs one tile: `inputs` are shape and values in the model's order. Returns the first
    /// output. `options` stops ONNX Runtime when the job is cancelled; OpenVINO asks `job`.
    pub(super) fn run<T>(
        &mut self,
        inputs: Vec<(Vec<usize>, Vec<T>)>,
        options: &RunOptions,
        job: &DenoiseJob,
    ) -> Result<(Vec<i64>, Vec<T>)>
    where
        T: PrimitiveTensorElementType + Copy + Debug + 'static,
    {
        job.check().map_err(anyhow::Error::msg)?;
        let result = match self {
            Self::OnnxRuntime(session) => run_onnx(session, inputs, options),
            #[cfg(all(
                feature = "native-openvino",
                target_os = "linux",
                target_arch = "x86_64"
            ))]
            Self::OpenVino(session) => session.run(&inputs, || job.is_cancelled()),
        };
        if result.is_err() {
            job.check().map_err(anyhow::Error::msg)?;
        }
        result
    }
}

fn run_onnx<T>(
    session: &mut Session,
    inputs: Vec<(Vec<usize>, Vec<T>)>,
    options: &RunOptions,
) -> Result<(Vec<i64>, Vec<T>)>
where
    T: PrimitiveTensorElementType + Copy + Debug + 'static,
{
    ensure!(
        session.inputs().len() == inputs.len(),
        "Unexpected number of model inputs"
    );
    let inputs = session
        .inputs()
        .iter()
        .zip(inputs)
        .map(|(input, (shape, values))| {
            let tensor = Tensor::from_array((shape, values.into_boxed_slice()))?;
            Ok((input.name().to_string(), tensor))
        })
        .collect::<Result<Vec<_>>>()?;
    let outputs = session.run_with_options(inputs, options)?;
    let (shape, values) = outputs[0].try_extract_tensor::<T>()?;
    Ok((shape.to_vec(), values.to_vec()))
}
