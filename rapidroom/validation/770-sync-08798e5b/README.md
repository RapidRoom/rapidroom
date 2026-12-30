# Upstream sync 08798e5b4: render check

Full-size PNG exports, 2026-12-24, on Intel Arc (Mesa, Vulkan). Both programs are hosted `agent-build.yml` release builds.

| role                | commit      | run         |
| ------------------- | ----------- | ----------- |
| before: 2.7.1 trial | `17f5232a9` | 51628066949 |
| after: this sync    | `62f913839` | 51668379541 |

Photos: `japan-a7c2-saturated-01.ARW` and `japan-a7c2-everyday-01.ARW` (CC0, `RapidRoom/test-photos` v2). The corpus has no raw with a black-and-white camera JPEG, so two copies got one: every JPEG inside the raw was replaced by its greyscale version. The sensor data is the same.

## Results

| photo                                  | edits compared                                                                                                        | result                                |
| -------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ------------------------------------- |
| color camera JPEG                      | none, color grading, saturation and vibrance, hue, vignette, tone, B&W, AgX, AgX with color grading, match camera off | 10 of 10 identical                    |
| B&W camera JPEG                        | none, saturation and vibrance, hue, tone, B&W, AgX, match camera off                                                  | 8 of 8 identical (none: two photos)   |
| B&W camera JPEG                        | vignette                                                                                                              | at most 1 of 255 apart                |
| B&W camera JPEG                        | color grading (two photos), AgX with color grading                                                                    | 3 of 3 changed: the grading now shows |
| both, edits saved without match camera | the same 22 cases                                                                                                     | 22 of 22 identical                    |

In the three changed exports the average color difference (dE76) is 9.3 to 11.0. Before, they had no color at all.

![Before and after](bw-camera-jpeg-color-grading.jpg)

Not rendered: scene LUTs and mask color grading on a raw with a black-and-white camera JPEG. By the code they change for the same reason.
