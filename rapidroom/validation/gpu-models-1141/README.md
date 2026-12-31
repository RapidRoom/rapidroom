# Foreground masks and Fast erase on the graphics card (#1141)

What was measured before the change, what the change does to masks and erased areas, and what is not
tested.

## Result

The real app on the laptop described below, with other work running: four photos (20 and 33 MP) opened
one after the other, each with two foreground masks and two Fast erases. Seconds from the click to the
result, memory as the highest value of the whole session with the photo open.

|                             | Foreground mask | Fast erase | Own memory | Graphics memory |
| --------------------------- | --------------- | ---------- | ---------- | --------------- |
| Before (2.9)                | 9.9 to 23.1     | 6.7 to 9.0 | 8.4 GB     | 1.4 GB          |
| Now                         | 3.2 to 8.2      | 2.9 to 6.2 | 3.1 GB     | 5.2 GB          |
| Now, GPU Acceleration off\* | 6.1 to 10.5     | 6.8 to 7.7 | 4.2 GB     | 1.3 GB          |

\* Two of the four photos, with less other work running (load 5 to 6) than in the first two rows (7 to 11).

Integrated graphics use the computer's own memory, so both memory columns count: together about 9.8 GB before
and 8.3 GB now. A model leaves the graphics card two minutes after its last use, as before (read in the code, not measured).

Two video features use the same models and change with them: automatic reframing (foreground) and the 3D scene
(erase). They were not measured. A new 3D scene differs slightly from before, like a new erase.

## The models alone

Intel Arc 140V laptop (integrated graphics), busy with other work; ONNX Runtime 1.25.1 and its WebGPU
plugin 0.6.0 as in the app; four of our CC0 photos, at least two rounds. Seconds per model run. A
foreground mask takes one or two runs.

|                                       | Load       | Run        | Own memory | Graphics memory |
| ------------------------------------- | ---------- | ---------- | ---------- | --------------- |
| Foreground, processor, before         | 1.6 to 2.5 | 7.8 to 9.9 | 6.0 GB     | 0               |
| Foreground, processor, now            | 0.9        | 3.8 to 4.8 | 1.8 GB     | 0               |
| Foreground, graphics card, fork's way | 1.4        | 1.7 to 2.6 | 0.6 GB     | 7.3 GB          |
| Foreground, graphics card, now        | 1.2        | 1.1 to 1.7 | 0.6 GB     | 3.4 GB          |
| Erase, processor (half precision)     | 1.1        | 3.1 to 7.2 | 1.6 GB     | 0               |
| Erase, graphics card, half precision  | 0.6        | 2.1 to 4.5 | 0.3 GB     | 1.1 GB          |
| Erase, graphics card, now             | 3.8        | 1.1 to 2.7 | 0.4 GB     | 2.5 GB          |

The sky mask was measured too. Its larger half already runs on the graphics card and stays as it is.

## Why the foreground model needs a rewrite

As shipped, the model does not run on the graphics card: one layer needs more storage buffers than
WebGPU allows. elhigu's fork replaces the patch layers and the 20 deformable convolutions with standard
layers when the model is loaded. Two changes were added here because that form took 7.3 GB:

- The sampling points of a deformable convolution are worked through in groups of at most 128 MB.
- Two convolutions over several joined tensors (480 and 320 MB) are computed one tensor at a time and
  added up.

The output of the model differs from before by at most one step of 255, in 13 to 118 of a million pixels.
Finishing the mask at full size can enlarge that at single pixels: 95 to 882 pixels of a 20 or 33 MP mask
changed at all, 17 to 149 by more than two steps, the largest by 116. This also applies to masks made on the
processor, which uses the rewritten model too.

## When the processor is used

- GPU Acceleration is off, or there is no graphics card with Vulkan.
- The computer has less free memory than the model needs (5 GB for the foreground, 4 GB for the erase).
- A dedicated graphics card is smaller than that. Only its size is known, not how much of it is in use: a card
  that is large enough but busy is tried, and the next rule applies.
- The run fails, or the result has invalid values or is one flat value for a varied photo. The graphics card
  gives its memory back, the run is repeated on the processor, and the card is not tried again for that model
  until the app is restarted or GPU Acceleration is switched off and on.
- The erase model for the graphics card (205 MB, once) can't be downloaded. If the processor's model is there,
  the app waits ten minutes before it tries again. If only the graphics card's model is there, the processor uses that one.

Tried in the real app, one or two photos each: GPU Acceleration off; no Vulkan driver; no network for the
download (the erase is then exactly the one of 2.9); only the new erase model on
disk, without network and with GPU Acceleration off (10 seconds); and a cancelled download (the erase stops
at once and leaves no file).

Not provoked in the app, covered by unit tests: a failing run and its repeat on the processor, an unusable
result, too little memory, a small dedicated card, the ten minutes after a failed download, and that Jobs then shows no failure.

## Erased areas, before and now

The graphics card needs the full precision erase model. It gives nearly the same picture on both
devices (one photo: 0.9 % of the erased pixels differ, by 18 of 255 at most), but not exactly the one of the half
precision model used on the processor.

| Photo                    | Mean difference | 99 of 100 pixels below | Largest |
| ------------------------ | --------------- | ---------------------- | ------- |
| `japan-a7c2-subject-01`  | 3.1             | 11                     | 31      |
| `japan-rx100m7-sky-01`   | 1.4             | 5                      | 10      |
| `oregon-a7c2-sky-01`     | 1.5             | 10                     | 59      |
| `oregon-a7c2-subject-01` | 0.9             | 3                      | 6       |

Steps of 255 inside the erased area, largest of the three color channels. With GPU Acceleration off the
erased areas are exactly the ones from before (checked on two photos). Below, the crops are brightened by the same
factor of 1.7.

![Erased areas before and now](erase.jpg)

Photos: our own, CC0, from the project's test photos.

## Not tested

- AMD and Nvidia cards.
- A computer with 16 GB of memory.
- Windows and macOS. They use the same devices as before, but two things reach them: Windows and Intel Macs
  also get the lighter foreground model when it runs on the processor, and the check of the result applies
  everywhere.
