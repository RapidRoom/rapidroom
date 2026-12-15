# Okeinla 1.1 before/after (#627)

100% crops of one CC0 regression-corpus raw, `canon-r50-24mp-craw.CR3` (Canon EOS R50, ISO 32000, CR3 C-RAW; raw.pixls.us, CC0-1.0, sha256 `38fc458f…cc28d7d8` as pinned in `rapidroom/regression/corpus.json`). It was not the training camera: Okeinla was trained on the Sony A7C II only. No private photos are used here.

Each panel shows Original (no denoise) | Best | Okeinla 1.1, at the same place and the same default settings.

| Panel                | What to look at                 |
| -------------------- | ------------------------------- |
| `sky-cloud-edge.png` | flat sky noise, soft cloud edge |
| `dark-hedge.png`     | deep shadows, thin stems        |
| `flowers.png`        | small saturated detail          |
| `willow-leaves.png`  | fine texture                    |
| `planter-grass.png`  | wood grain, grass               |

## How they were made

- Best: `rapidroom denoise --marked <dir> --method best` with the hosted main build `a66b6c1e` (no Sharpen), 127 s wall on the laptop CPU.
- Okeinla: `rapidroom denoise --marked <dir> --method okeinla` with the agent build of this branch at `00c2ffea`. It took 56 s wall on OpenVINO CPU (Intel Core Ultra 7 258V, 4 threads). The GPU was not used: the staged OpenVINO runtime has no GPU plugin.
- Each file (the CR3 and both DNGs) was exported with the branch build: `rapidroom export <file> --format tiff --tiff-bit-depth 16`, with fresh empty XDG data/config/cache dirs. The crops are the top 8 bits of those TIFFs. The renders are pixel-aligned (best correlation at shift 0,0).
- The Okeinla DNG also opens in LibRaw 0.22.2 (rawpy 0.28: LinearRaw, 3 colours, black 0, same camera white balance) and in darktable 5.6.1 (`darktable-cli`, default settings: correct colours and orientation).

## Half-float DNG (review of #696)

The crops above come from the first version, which wrote Float32 DNGs (290 MB for this file). The branch now writes 16-bit floats with Deflate (`cf5079ae`, 87.5 MB). Same file, same branch build:

- the linear data differs from the Float32 DNG by at most 0.049% (relative);
- RapidRoom's 16-bit export differs by at most 0.145% of full scale (mean 0.008%), so the crops are unchanged at 8 bits for practical purposes;
- LibRaw's linear development differs by +0.02%;
- darktable 5.6.1 opens it.

Best and Fast DNGs from the same build are byte-identical to the base build `3a85702a`: SHA-256 `76fafc38…` (Best) and `d09c402b…` (Fast).

## Why Okeinla's shadows render darker than the others

Linear camera RGB means of 500 × 750 blocks were compared against the source raw (black/white normalised). Okeinla's output keeps the source means; Best's DNG from the main build lifts the darkest blocks. The original's render is also lifted in the shadows, because RapidRoom clamps negative noise after the camera matrix. So the darker, warmer Okeinla shadows in the crops are the faithful ones, not a loss.

```
src G x1000 | src RGB x1000 | okeinla/src | best/src   (linear camera RGB, 500x750 blocks)
 11.53 [ 5.6  11.53  4.63] [0.991 0.975 0.996] [1.932 1.718 2.486]
 13.47 [ 6.82 13.47  5.44] [0.981 0.977 1.001] [1.721 1.595 2.249]
 14.77 [ 7.44 14.77  5.79] [0.984 0.972 0.995] [1.64  1.526 2.165]
 22.61 [11.97 22.61  8.82] [0.988 0.983 0.992] [1.337 1.304 1.723]
 28.30 [16.33 28.3  11.36] [0.985 0.988 0.972] [1.215 1.224 1.529]
 29.39 [16.94 29.39 11.47] [0.976 0.98  0.984] [1.221 1.228 1.557]
 33.38 [18.72 33.38 12.41] [1.068 0.982 1.047] [1.179 1.187 1.504]
 37.19 [20.13 37.19 14.78] [1.075 0.981 1.03 ] [1.167 1.164 1.403]
 43.12 [23.58 43.12 18.36] [1.052 0.98  1.027] [1.13  1.132 1.312]
 43.25 [24.54 43.25 17.06] [1.002 0.992 0.992] [1.106 1.119 1.316]
 45.72 [25.57 45.72 19.28] [0.974 0.977 0.974] [1.084 1.1   1.265]
 54.52 [31.18 54.52 20.49] [1.006 0.988 1.004] [1.074 1.087 1.26 ]
 55.34 [32.53 55.34 21.94] [0.997 0.992 0.988] [1.061 1.081 1.227]
 60.67 [35.95 60.67 24.2 ] [0.986 0.985 0.99 ] [1.042 1.063 1.196]
 61.30 [36.32 61.3  26.22] [0.996 0.994 0.993] [1.031 1.052 1.161]
 66.32 [37.91 66.32 30.18] [1.002 0.998 1.005] [1.027 1.043 1.124]
 67.65 [35.64 67.65 33.48] [1.02  0.985 1.012] [1.075 1.074 1.157]
 69.45 [36.77 69.45 34.05] [1.011 0.986 1.003] [1.069 1.07  1.154]
 70.09 [40.46 70.09 32.29] [0.995 0.995 1.001] [1.026 1.042 1.119]
 73.57 [45.92 73.57 31.74] [0.996 0.994 0.994] [1.033 1.047 1.128]
 73.73 [40.31 73.73 36.58] [0.994 0.987 0.989] [1.057 1.061 1.13 ]
 75.98 [44.64 75.98 32.44] [1.003 1.002 1.003] [1.015 1.034 1.116]
 76.38 [47.63 76.38 35.23] [1.    0.992 0.983] [1.026 1.039 1.095]
 76.78 [44.64 76.78 34.5 ] [1.    0.998 0.999] [1.013 1.031 1.099]
 80.95 [55.71 80.95 34.07] [1.002 0.997 1.001] [1.025 1.042 1.121]
 87.86 [52.69 87.86 34.37] [1.007 0.999 1.   ] [1.015 1.031 1.115]
 92.33 [58.86 92.33 42.3 ] [1.004 0.999 0.996] [1.036 1.046 1.109]
 94.70 [58.88 94.7  39.37] [0.999 0.996 1.001] [1.006 1.021 1.084]
 94.91 [58.37 94.91 46.47] [0.997 1.    1.004] [1.007 1.018 1.049]
101.38 [ 60.55 101.38  38.48] [1.003 0.992 1.004] [1.003 1.019 1.093]
101.50 [ 63.69 101.5   49.12] [1.001 0.998 0.998] [1.005 1.015 1.043]
102.66 [ 61.26 102.66  44.55] [1.009 1.007 1.008] [1.003 1.016 1.064]
107.96 [ 66.55 107.96  51.13] [0.999 0.996 0.997] [1.011 1.02  1.055]
125.37 [ 78.36 125.37  53.01] [1.003 0.996 0.997] [1.003 1.011 1.046]
130.31 [ 84.25 130.31  59.43] [1.005 1.    1.003] [1.001 1.007 1.03 ]
130.80 [ 86.29 130.8   57.04] [1.002 1.002 1.012] [1.001 1.007 1.035]
132.50 [ 85.1  132.5   53.28] [0.998 0.996 1.003] [1.001 1.011 1.054]
133.63 [ 89.03 133.63  59.2 ] [0.996 0.993 0.988] [1.002 1.009 1.036]
143.55 [ 92.85 143.55  63.83] [1.002 1.003 1.006] [1.    1.008 1.035]
150.13 [100.9  150.13  63.88] [0.995 0.993 0.994] [1.001 1.007 1.034]
157.57 [107.38 157.57  70.29] [0.999 1.002 1.008] [1.    1.004 1.02 ]
163.62 [107.8  163.62  73.22] [1.003 0.997 0.998] [1.    1.004 1.019]
164.25 [110.88 164.25  75.27] [1.002 1.004 1.01 ] [1.    1.004 1.019]
178.62 [ 84.21 178.62 121.74] [0.999 0.998 0.999] [1.001 1.003 1.005]
183.47 [ 92.69 183.47 114.18] [0.997 1.    0.996] [1.001 1.003 1.007]
203.72 [104.12 203.72 126.22] [0.995 1.    0.996] [1.001 1.003 1.008]
213.36 [147.02 213.36 100.97] [1.002 1.007 1.008] [0.999 1.    1.007]
221.88 [153.55 221.88 104.54] [1.004 1.006 1.01 ] [0.999 1.    1.005]
239.27 [165.02 239.27 114.36] [1.006 1.007 1.014] [1.    1.    1.001]
253.55 [ 95.06 253.55 222.2 ] [1.012 0.998 1.002] [1.    1.    0.998]
254.66 [ 96.15 254.66 221.93] [1.012 0.997 1.003] [1.    1.    0.998]
255.30 [100.34 255.3  217.57] [1.01  0.998 1.001] [1.    1.    0.998]
256.12 [ 98.05 256.12 221.88] [1.009 0.997 1.003] [1.    1.    0.998]
257.54 [ 99.97 257.54 221.16] [1.009 0.997 1.002] [1.    1.    0.998]
311.18 [125.03 311.18 259.48] [0.993 1.    0.998] [1.    1.    0.999]
321.86 [141.82 321.86 243.63] [0.987 1.001 0.998] [1.001 1.001 1.002]
323.77 [129.85 323.77 269.68] [0.994 0.999 0.998] [0.999 1.    0.999]
328.41 [126.88 328.41 278.53] [0.995 1.001 0.999] [1.    1.    0.999]
330.59 [129.86 330.59 278.24] [0.993 0.999 0.998] [1.    1.    0.999]
337.52 [135.95 337.52 279.94] [0.994 1.001 0.996] [1.    1.    0.999]
364.60 [156.08 364.6  283.  ] [0.988 1.    0.999] [1.    1.001 1.   ]
409.97 [181.04 409.97 313.5 ] [0.988 1.002 0.998] [1.    1.001 1.   ]
422.56 [175.06 422.56 335.85] [0.996 1.002 1.001] [1.001 1.    0.999]
433.32 [184.91 433.32 338.04] [0.992 1.001 1.   ] [1.001 1.    0.999]
```
