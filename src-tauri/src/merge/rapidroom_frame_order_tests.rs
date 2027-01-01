//! The last digits of a sum of floats depend on the order of its parts, so a merge must not add the
//! photos in the order in which they happen to be ready (#1220).
use super::*;
use crate::merge::raster::Raster;
use std::time::Duration;

const COUNT: usize = 5;
const SIZE: (usize, usize) = (96, 64);

/// Photos `0.png`, `1.png`, … of the same scene, each a little brighter and with its own noise.
pub(super) fn photos(dir: &std::path::Path) -> Vec<String> {
    let mut seed = 7u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 20) as u16
    };
    (0..COUNT)
        .map(|index| {
            let image = image::ImageBuffer::from_fn(SIZE.0 as u32, SIZE.1 as u32, |x, y| {
                let scene = ((x / 7 + y / 5) % 9) as u16 * 3000;
                image::Rgb(
                    [0, 1, 2].map(|c| 3000 + scene / (c + 1) + index as u16 * 3000 + noise()),
                )
            });
            let path = dir.join(format!("{index}.png"));
            image::DynamicImage::ImageRgb16(image).save(&path).unwrap();
            path.to_string_lossy().into_owned()
        })
        .collect()
}

/// Runs `render` twice, once with the first photo ready first and once with the last one.
pub(super) fn assert_same_in_any_order(mut render: impl FnMut(&MergeContext) -> Raster) {
    let (settings, memory_budget) = (AppSettings::default(), MemoryBudget::new(1 << 40));
    let mut with_delays = |delay: fn(usize) -> usize| {
        // A photo reports its name when its work begins.
        let progress = |message: String| {
            let named = (0..COUNT).find(|index| message.contains(&format!("'{index}.png'")));
            if let Some(index) = named {
                std::thread::sleep(Duration::from_millis(80 * delay(index) as u64));
            }
        };
        render(&MergeContext {
            app_handle: None,
            settings: &settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &|| false,
        })
    };
    let first_ready_first = with_delays(|index| index);
    let last_ready_first = with_delays(|index| COUNT - 1 - index);
    assert!(
        first_ready_first.data == last_ready_first.data,
        "the merge depends on which photo is ready first"
    );
}
