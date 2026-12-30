<p align="center">
  <img src="assets/rapidroom-logo.png" alt="RapidRoom logo" width="160">
</p>

<h1 align="center">RapidRoom</h1>

<p align="center"><b>The community build of <a href="https://github.com/CyberTimon/RapidRAW">RapidRAW</a>: a fast, GPU-accelerated raw photo editor, with the best work from across its community in one place.</b></p>

RapidRAW is a free, open-source raw editor by [Timon Käch (CyberTimon)](https://github.com/CyberTimon), and a great alternative to Lightroom. RapidRoom is the same app, kept close to upstream, plus the improvements that people building on RapidRAW have made in their own forks: tested together, credited to their authors, and offered back upstream.

## Highlights

The summary below is a historical snapshot. Current change records are in [rapidroom/changes/](../rapidroom/changes/README.md); releases include a generated changelog, and the **RapidRoom change list** workflow publishes previews.

<!-- rapidroom-changes:start -->

- **Bring your Lightroom collections along:** import collection sets and collections from a catalog
- **Rename photos, not just files.** RAW+JPEG pairs and all their sidecars move together, bursts number in shooting order, and you see every new name before anything changes, with undo.
- **Reference View like Lightroom.** Pin one photo next to the one you are editing, then match the look while you move through the filmstrip.
- **Pick and reject flags for culling,** separate from stars: P, X and U as in Lightroom, a flag filter, and rejects that darktable, Bridge and Lightroom understand.
- **Presets at your fingertips.** Presets sit in the left sidebar as compact rows: hover to preview one on your photo, click to apply, and star favorites to pin them on top.
- **Lights Out, Lightroom-style.** Press L to dim everything but the photo, again for pure black, Escape to come back. Good for judging night shots.
- **Targeted colour adjustment.** Pick Hue, Saturation or Luminance in the expanded Color Mixer, then drag up or down on a colour in the photo to change just the bands it contains.
- **More sliders on a laptop screen.** An optional compact layout puts each slider's label, track and value on one line, so more controls fit without scrolling.
- **Lens profiles that actually fit.** Distortion and vignetting from the Lensfun database are applied the way Lensfun defines them, including full frame lenses on APS-C bodies.
- **Export for Instagram and print.** Built-in Instagram 4:5, 1:1 and 1.91:1 presets, optional output sharpening for screen or print, and `--preset` to use any export preset from the command line.
- **A white balance picker you can trust.** It reads the untouched raw data, averages a square or a dragged area, and shows a live preview before you click, which helps with mixed-light night shots.
- **Your keywords travel with your exports.** Tags you add show up as keywords in Lightroom, digiKam, photo sites and stock agencies.
- **Browse memory cards safely:** read-only Card mode never writes to the card
- **Star ratings you set in the camera show up in the library.**
- **Faster culling:** rate with 0–5 and jump straight to the next photo, and filter for exactly N stars.
- **Bring your Lightroom edits along:** import XMP sidecars
- **Sony camera aspect ratios are respected.** 4:3, square and 16:9 shots start with the camera framing, and you can expand the crop back to the full image.
- **At home on Linux tiling desktops.** The native title bar works with Wayland compositors like Hyprland instead of fighting them.
- **Colour-managed exports.** JPEG, PNG and TIFF files carry an sRGB profile, so browsers, other apps and print labs show your colours as intended.
- **Sony lossless M/S and Canon mRAW/sRAW raws open correctly**, without the green borders upstream still shows.
- **Private and offline by default.** Nothing is contacted at startup except the update check: no Google Fonts, and the cloud sign-in service loads only if you use cloud features.
- **Your edits are safer.** Edits are saved crash-safe, a damaged mask no longer wipes out the others, and a corrupt panel layout no longer resets your settings.
- **Keyboard-friendly.** You can always see where keyboard focus is when you Tab through the app.
- **Reliable batch exports.** Large exports no longer slip another photo into some images, and colour and luminance masks now apply correctly when exporting.

94 improvements on top of RapidRAW so far, including fixes for 15 upstream issues that are still open there. Every change, with its source and upstream status, is in the [changelog](../CHANGES.md).
<!-- rapidroom-changes:end -->

## Lightroom import calibration

Lightroom import is uncalibrated: global adjustments and masks are not ready for real use until full import calibration (#31 and #133) is complete. See the [import instructions](../README.md#importing-lightroom-xmp-sidecars).

## Why RapidRoom

- **One home for the community's work.** RapidRAW has hundreds of forks, and many of them fix the same things separately. RapidRoom brings the best of them into one build that's tested against a pixel-exact regression set.
- **AI-assisted contributions welcome.** They're held to the same review and tests as any other change, and disclosed honestly. See [CONTRIBUTING](CONTRIBUTING.md).
- **Friendly with upstream.** We merge RapidRAW regularly and offer our fixes back as pull requests.
- **Credit where it's due.** Original authors stay on the commits and are listed in [CREDITS.md](../CREDITS.md).

## An editor you can talk to

We're building RapidRoom so that an AI assistant like Claude can do everything the interface can, such as moving sliders, making masks, trying different looks on virtual copies, building and applying presets, and exporting for Instagram or print. You describe what you want ("too cold and flat, I'd like it moodier with warm highlights"), and the assistant makes the edit and explains what it did.

Because the full interface stays in front of you, you see every change as it happens: the sliders move and the masks appear. That makes it a tutor as well as an assistant.

- **In a hurry?** Ask it to get the photo as good as possible, then approve or tweak the result.
- **Learning?** Ask it to walk you through it: which slider to reach for first, what it does, and why. Then try it yourself and ask for feedback.
- **Exploring?** Ask for five or six different looks as virtual copies, and pick your favourite.

You stay in charge. Every AI change shows up in the history and can be undone, and control stays on your machine. The Linux packages include an [MCP server](../rapidroom/MCP.md) through which an assistant works on the open photo, and a built-in terminal for starting one inside the app. AI control is off until you switch it on. There is also a [RapidRoom editing skill](../rapidroom/plugin/README.md). This is work in progress: follow along on the [project board](https://github.com/orgs/RapidRoom/projects/1).

## Install

### Install from the package repository

On Fedora, Debian and Ubuntu (x86_64), set up the signed package repository once, and `dnf upgrade` or `apt upgrade` will bring each new release.

```bash
sudo curl -fsSLo /etc/yum.repos.d/rapidroom.repo https://rapidroom.github.io/rapidroom/rapidroom.repo
sudo dnf install rapid-room
```

Debian and Ubuntu:

```bash
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/rapidroom.gpg https://rapidroom.github.io/rapidroom/rapidroom-archive-key.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/rapidroom.gpg] https://rapidroom.github.io/rapidroom/apt stable main" | sudo tee /etc/apt/sources.list.d/rapidroom.list
sudo apt update
sudo apt install rapid-room
```

The repository keeps the latest three published releases. The key fingerprint is on the [repository page](https://rapidroom.github.io/rapidroom/).

### Build from source

To build from source instead, you need [Rust](https://www.rust-lang.org/tools/install) and [Node.js](https://nodejs.org/), and on Linux the [Tauri prerequisites](https://tauri.app/start/prerequisites/):

```bash
git clone https://github.com/RapidRoom/rapidroom.git
cd rapidroom
npm install
npm run tauri build
```

For the full feature tour, tethering, the CLI and system requirements, see the [RapidRAW README](../README.md).

Keeping your photos on a NAS? Read [how to share a photo folder](../rapidroom/docs/SHARED-LIBRARY.md). Printing? Read [how to see the print on screen first](../rapidroom/docs/SOFT-PROOFING.md).

## Get involved

Bug reports, fixes and features from your own fork are all welcome. Start with [CONTRIBUTING](CONTRIBUTING.md). What's planned is on the [roadmap](https://github.com/orgs/RapidRoom/projects/1); questions and ideas go to [Discussions](https://github.com/RapidRoom/rapidroom/discussions). If you maintain a RapidRAW fork and want to help run RapidRoom, open an issue. See [GOVERNANCE](GOVERNANCE.md) for how decisions are made.

## Support upstream

RapidRoom exists because of RapidRAW. If you find it useful, please support CyberTimon on [Ko-fi](https://ko-fi.com/cybertimon).

## License

[AGPL-3.0](../LICENSE), the same as RapidRAW.

The AI models are separate downloads with their own licences, some of which limit how they may be used. They are listed in [`src-tauri/resources/licenses/`](../src-tauri/resources/licenses/) and are not covered by RapidRoom's AGPL.

<sub>RapidRoom is an independent community project, not affiliated with or endorsed by CyberTimon or the RapidRAW project. Please report RapidRoom bugs here, not upstream.</sub>
