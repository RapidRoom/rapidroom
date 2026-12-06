"""Native mask composition probe (#629): add, subtract and intersect through the real preview pipeline.

Builds masks over the owned CC0 photo with private authenticated MCP calls (no model requests),
reads each composed matte with `render_mask` (the same preview path the editor uses) and compares
it with what the sub-mask list means: components run in list order, add = union, subtract removes,
intersect keeps the overlap. Every case is recorded; a case that disagrees is reported in
`mask-probe-evidence.json` and fails the run, so a regression shows up as a named case.
"""

import base64
import io
import json
import shutil
import time
from pathlib import Path

from PIL import Image

from mcp_clients import image_state, rpc, run_client_checks
from mcp_history import read_tool

WIDTH, HEIGHT = 4608, 3072
CX, CY = WIDTH // 2, HEIGHT // 2
BOUND = 768
SCALE = BOUND / WIDTH


def radial(sub_id, cx, cy, radius, mode="additive", invert=False, opacity=100):
    return {"id": sub_id, "type": "radial", "mode": mode, "invert": invert, "opacity": opacity,
            "parameters": {"centerX": cx, "centerY": cy, "radiusX": radius, "radiusY": radius,
                           "rotation": 0, "feather": 0}}


def rectangle(sub_id, cx, cy, width, height, mode="additive"):
    return {"id": sub_id, "type": "rectangle", "mode": mode,
            "parameters": {"centerX": cx, "centerY": cy, "width": width, "height": height,
                           "rotation": 0, "roundness": 0, "feather": 0}}


def linear(sub_id, mode="additive"):
    return {"id": sub_id, "type": "linear", "mode": mode,
            "parameters": {"startX": CX - 400, "startY": CY, "endX": CX + 400, "endY": CY, "range": 300}}


def luminance(sub_id, x, y, mode="additive", tolerance=25, feather=0):
    return {"id": sub_id, "type": "luminance", "mode": mode,
            "parameters": {"targetX": x, "targetY": y, "tolerance": tolerance, "grow": 0, "feather": feather}}


def color(sub_id, x, y, mode="additive", tolerance=25, feather=0):
    return {"id": sub_id, "type": "color", "mode": mode,
            "parameters": {"targetX": x, "targetY": y, "tolerance": tolerance, "grow": 0, "feather": feather}}


def run_mask_probe_checks(case, smoke):
    from smoke import save, wait_for

    wire = run_client_checks(case, smoke, wire_only=True)
    wire["transport"] = "authenticated loopback HTTP; no model requests"
    smoke.step("private authenticated MCP reads for mask probe", wire)
    endpoint = json.loads((case / "config/io.github.CyberTimon.RapidRAW/mcp-endpoint.json").read_text())
    url, token = endpoint["url"], endpoint["token"]
    path = str(case / "input/smoke.ARW")
    folder = case / "mask-probe"
    folder.mkdir(mode=0o700)
    evidence = {"cases": [], "photos": []}

    def revision():
        return image_state(url, path, token=token)["editRevision"]

    def upsert(masks):
        return read_tool(url, token, "upsert_masks", {"imagePath": path, "expectedRevision": revision(),
                                                      "masks": masks})

    def matte(mask_id, bound=BOUND):
        result = rpc(url, "tools/call", {"name": "render_mask", "arguments": {
            "imagePath": path, "maskId": mask_id, "maxDimension": bound}}, token=token)
        if result.get("isError"):
            raise RuntimeError("render_mask failed: " + str(result))
        payloads = [base64.b64decode(item["data"]) for item in result["content"] if item["type"] == "image"]
        if len(payloads) != 1:
            raise RuntimeError("render_mask returned %d images" % len(payloads))
        return Image.open(io.BytesIO(payloads[0])).convert("L")

    def at(image, x, y):
        return image.getpixel((min(int(x * image.width / WIDTH), image.width - 1),
                               min(int(y * image.height / HEIGHT), image.height - 1)))

    def container(mask_id, subs, **extra):
        return {"id": mask_id, "name": mask_id, "adjustments": {"exposure": 0.5}, "subMasks": subs, **extra}

    def case_run(name, mask, expectations):
        upsert([mask])
        image = matte(mask["id"])
        image.save(folder / (name + ".png"))
        observed = [{"x": x, "y": y, "expect": expect, "got": at(image, x, y)}
                    for (x, y, expect) in expectations]
        bad = [o for o in observed
               if (o["got"] < 230 if o["expect"] == 255 else o["got"] > 25 if o["expect"] == 0
                   else abs(o["got"] - o["expect"]) > 12)]
        evidence["cases"].append({"name": name, "ok": not bad, "points": observed,
                                  "sub_masks": [(s["type"], s.get("mode", "additive")) for s in mask["subMasks"]]})
        save(case / "mask-probe-evidence.json", evidence)
        return not bad

    big, small = 900, 300
    spec = [
        ("add-two-discs", container("m1", [radial("a", 1500, CY, 400), radial("b", 3100, CY, 400)]),
         [(1500, CY, 255), (3100, CY, 255), (CX, CY, 0)]),
        ("subtract-hole", container("m2", [radial("a", CX, CY, big), radial("b", CX, CY, small, "subtractive")]),
         [(CX, CY, 0), (CX + 600, CY, 255), (CX + 1300, CY, 0)]),
        ("subtract-then-add-refills", container("m3", [radial("a", CX, CY, big),
            radial("b", CX, CY, small, "subtractive"), radial("c", CX, CY, 100)]),
         [(CX, CY, 255), (CX + 200, CY, 0), (CX + 600, CY, 255)]),
        ("intersect-keeps-overlap", container("m4", [radial("a", CX - 350, CY, big),
            radial("b", CX + 350, CY, big, "intersect")]),
         [(CX, CY, 255), (CX - 1100, CY, 0), (CX + 1100, CY, 0)]),
        ("inverted-subtract-keeps-what-it-covers", container("m5", [radial("a", CX, CY, big),
            radial("b", CX, CY, small, "subtractive", invert=True)]),
         [(CX, CY, 255), (CX + 600, CY, 0)]),
        ("half-opacity-subtract", container("m6", [radial("a", CX, CY, big),
            radial("b", CX, CY, small, "subtractive", opacity=50)]),
         [(CX, CY, 128), (CX + 600, CY, 255)]),
        ("rectangle-minus-rectangle", container("m7", [rectangle("a", CX, CY, 2400, 1600),
            rectangle("b", CX, CY, 800, 600, "subtractive")]),
         [(CX, CY, 0), (CX + 1000, CY, 255), (CX + 1500, CY, 0)]),
        ("container-invert-after-subtract", container("m8", [radial("a", CX, CY, big),
            radial("b", CX, CY, small, "subtractive")], invert=True),
         [(CX, CY, 255), (CX + 600, CY, 0), (200, 200, 255)]),
        # #653: the first component is the base, whatever its mode says (it used to leave the mask empty).
        ("subtract-in-first-position-is-the-base", container("m9", [radial("a", CX, CY, big, "subtractive"),
            radial("b", CX, CY, small, "subtractive")]),
         [(CX, CY, 0), (CX + 600, CY, 255), (CX + 2200, CY, 0)]),
    ]
    for name, mask, expectations in spec:
        ok = case_run(name, mask, expectations)
        smoke.step("mask composition: " + name, {"ok": ok})

    # Range masks read the warped photo: a subtract must be the exact complement of the same add.
    for kind, make in (("luminance", luminance), ("color", color)):
        for tolerance, feather in ((25, 0), (25, 35)):
            tag = "%s-t%d-f%d" % (kind, tolerance, feather)
            upsert([container(tag + "-add", [make("r", CX, CY, tolerance=tolerance, feather=feather)]),
                    container(tag + "-sub", [rectangle("a", CX, CY, WIDTH, HEIGHT),
                                            make("r", CX, CY, "subtractive", tolerance, feather)])])
            added, removed = matte(tag + "-add"), matte(tag + "-sub")
            added.save(folder / (tag + "-add.png"))
            removed.save(folder / (tag + "-sub.png"))
            worst = max(abs(a + r - 255) for a, r in zip(added.getdata(), removed.getdata()))
            coverage = sum(1 for a in added.getdata() if a > 127) / (added.width * added.height)
            ok = worst <= 2 and 0.001 < coverage
            evidence["cases"].append({"name": tag + "-subtract-is-complement", "ok": ok,
                                      "worst_difference": worst, "added_coverage": coverage})
            save(case / "mask-probe-evidence.json", evidence)
            smoke.step("range mask complement: " + tag, {"ok": ok, "worst_difference": worst,
                                                           "added_coverage": round(coverage, 4)})

    settings = json.loads((case / "mask-probe-test.json").read_text())
    if not settings.get("photos"):
        run_module_sweep(case, smoke, url, token, path, evidence)
    if settings.get("photos"):
        run_ai_probe(case, smoke, url, token, evidence, Path(settings["photos"]), folder)
    failed = [c["name"] for c in evidence["cases"] if not c["ok"]]
    save(case / "mask-probe-evidence.json", evidence)
    if failed:
        raise RuntimeError("Mask composition cases disagree with the sub-mask order rules: " + ", ".join(failed))


def run_ai_probe(case, smoke, url, token, evidence, photos, folder):
    """Real AI masks on the maintainer's photos, plus add/subtract with AI components (#629, #222)."""
    from smoke import save, wait_for

    def tool(name, **arguments):
        result = rpc(url, "tools/call", {"name": name, "arguments": arguments}, token=token)
        if result.get("isError"):
            raise RuntimeError(name + " failed: " + str(result)[:600])
        return result

    def png(result):
        payloads = [base64.b64decode(i["data"]) for i in result["content"] if i["type"] == "image"]
        return Image.open(io.BytesIO(payloads[0])).convert("L")

    for source in sorted(p for p in photos.iterdir() if p.is_file()):
        target = case / "input" / source.name
        shutil.copy2(source, target)
        path = str(target)
        stem = source.stem
        record = {"photo": source.name, "steps": {}}
        evidence["photos"].append(record)
        try:
            tool("select_image", imagePath=path)
            wait_for(lambda: image_state(url, path, token=token)["imagePath"] == path, "select " + stem, 120)
            time.sleep(2)
            revision = lambda: image_state(url, path, token=token)["editRevision"]
            full = lambda mask_id: png(tool("render_mask", imagePath=path, maskId=mask_id, maxDimension=2048))
            for kind, sub_type in (("foreground", "ai-foreground"), ("sky", "ai-sky")):
                mask_id = "%s-%s" % (kind, "m")
                started = time.time()
                tool("upsert_masks", imagePath=path, expectedRevision=revision(), masks=[
                    {"id": mask_id, "name": kind, "adjustments": {"exposure": 0.3},
                     "subMasks": [{"id": kind + "-sub", "type": sub_type, "parameters": {}}]}])
                try:
                    tool("generate_ai_mask", imagePath=path, expectedRevision=revision(), maskId=mask_id,
                         subMaskId=kind + "-sub", kind=kind)
                except RuntimeError as error:
                    record["steps"][kind] = {"error": str(error)[:300]}
                    continue
                matte = full(mask_id)
                matte.save(folder / ("%s_%s.png" % (stem, kind)))
                record["steps"][kind] = {"seconds": round(time.time() - started, 1), "size": matte.size}
                save(case / "mask-probe-evidence.json", evidence)
            # add/subtract with AI components: foreground minus sky must equal foreground where sky is off.
            fg, sky = full("foreground-m"), full("sky-m")
            state = image_state(url, path, token=token)["adjustments"]["masks"]
            by_id = {m["id"]: m for m in state}
            params = {k: by_id[k]["subMasks"][0]["parameters"] for k in ("foreground-m", "sky-m")}
            for key, kind in (("foreground-m", "foreground"), ("sky-m", "sky")):
                data = params[key].get("maskDataBase64")
                if data:
                    (folder / ("%s_%s_fullres.png" % (stem, kind))).write_bytes(
                        base64.b64decode(data.split(",", 1)[-1]))
                record["steps"][kind + "_has_full_res_data"] = bool(data)
            tool("upsert_masks", imagePath=path, expectedRevision=revision(), masks=[
                {"id": "ai-add", "name": "fg add sky", "adjustments": {"exposure": 0.3}, "subMasks": [
                    {"id": "ai-add-a", "type": "ai-foreground", "mode": "additive", "parameters": params["foreground-m"]},
                    {"id": "ai-add-b", "type": "ai-sky", "mode": "additive", "parameters": params["sky-m"]}]},
                {"id": "ai-sub", "name": "fg minus sky", "adjustments": {"exposure": 0.3}, "subMasks": [
                    {"id": "ai-sub-a", "type": "ai-foreground", "mode": "additive", "parameters": params["foreground-m"]},
                    {"id": "ai-sub-b", "type": "ai-sky", "mode": "subtractive", "parameters": params["sky-m"]}]},
                {"id": "ai-int", "name": "fg and sky", "adjustments": {"exposure": 0.3}, "subMasks": [
                    {"id": "ai-int-a", "type": "ai-foreground", "mode": "additive", "parameters": params["foreground-m"]},
                    {"id": "ai-int-b", "type": "ai-sky", "mode": "intersect", "parameters": params["sky-m"]}]}])
            ai_module_sweep(url, token, path, params["foreground-m"], fg, record)
            save(case / "mask-probe-evidence.json", evidence)
            added, minus, both = full("ai-add"), full("ai-sub"), full("ai-int")
            import numpy as np
            for label, image in (("ai-add", added), ("ai-sub", minus), ("ai-int", both)):
                image.save(folder / ("%s_%s.png" % (stem, label)))
            f, s_, a, m, i = (np.asarray(x, dtype=np.int16) for x in (fg, sky, added, minus, both))
            for label, got, want in (("add", a, np.maximum(f, s_)), ("sub", m, np.maximum(f - s_, 0)),
                                     ("int", i, np.minimum(f, s_))):
                where = np.argwhere(np.abs(got - want) > 3)
                record["steps"]["diff_" + label] = {"pixels": int(len(where)),
                    "bbox": [int(where.min(0)[1]), int(where.min(0)[0]), int(where.max(0)[1]), int(where.max(0)[0])] if len(where) else None}
            checks = {"add_is_union": int(np.abs(a - np.maximum(f, s_)).max()),
                      "subtract_is_difference": int(np.abs(m - np.maximum(f - s_, 0)).max()),
                      "intersect_is_overlap": int(np.abs(i - np.minimum(f, s_)).max())}
            record["steps"]["ai_composition_max_abs_difference"] = checks
            ok = all(value <= 3 for value in checks.values())
            evidence["cases"].append({"name": stem + "-ai-add-subtract-intersect", "ok": ok, **checks})
            save(case / "mask-probe-evidence.json", evidence)
            smoke.step("AI masks and AI add/subtract/intersect: " + stem, {"ok": ok, **checks})
        except Exception as error:
            record["error"] = str(error)[:500]
            evidence["cases"].append({"name": stem + "-ai", "ok": False, "error": record["error"]})
            save(case / "mask-probe-evidence.json", evidence)


SWEEP = {
    "exposure": {"exposure": 2.0}, "brightness": {"brightness": 2.0}, "contrast": {"contrast": 80},
    "highlights": {"highlights": -80}, "shadows": {"shadows": 80}, "whites": {"whites": 80},
    "blacks": {"blacks": -80}, "saturation": {"saturation": 80}, "vibrance": {"vibrance": 80},
    "temperature": {"temperature": 60}, "tint": {"tint": 60}, "hue": {"hue": 60},
    "clarity": {"clarity": 100}, "structure": {"structure": 100}, "dehaze": {"dehaze": 80},
    "sharpness": {"sharpness": 100, "sharpnessThreshold": 0},
    "lumaNoiseReduction": {"lumaNoiseReduction": 100}, "colorNoiseReduction": {"colorNoiseReduction": 100},
    "flareAmount": {"flareAmount": 100}, "glowAmount": {"glowAmount": 100}, "halationAmount": {"halationAmount": 100},
    "motionBlurAmount": {"motionBlurAmount": 80, "motionBlurAngle": 0},
    "pixelateAmount": {"pixelateAmount": 60},
    "hsl": {"hsl": {"blues": {"hue": 40, "saturation": 80, "luminance": -40}}},
    "colorGrading": {"colorGrading": {"shadows": {"hue": 200, "saturation": 80, "luminance": 0},
                                      "highlights": {"hue": 30, "saturation": 80, "luminance": 0}}},
}


def run_module_sweep(case, smoke, url, token, path, evidence):
    from smoke import save

    def preview(masks):
        result = rpc(url, "tools/call", {"name": "get_preview", "arguments": {
            "imagePath": path, "maxDimension": 768, "adjustmentsMode": "patch",
            "adjustments": {"masks": masks}}}, token=token)
        if result.get("isError"):
            raise RuntimeError("get_preview failed: " + str(result)[:400])
        payloads = [base64.b64decode(i["data"]) for i in result["content"] if i["type"] == "image"]
        return Image.open(io.BytesIO(payloads[0])).convert("RGB")

    def mask(adjustments):
        return [{"id": "sweep", "name": "sweep", "visible": True, "invert": False, "opacity": 100,
                 "adjustments": adjustments, "subMasks": [{"id": "sweep-r", "type": "rectangle", "visible": True,
                 "invert": False, "opacity": 100, "mode": "additive", "parameters": {
                     "centerX": CX, "centerY": CY, "width": 2400, "height": 1600, "rotation": 0,
                     "roundness": 0, "feather": 0}}]}]

    import numpy as np
    base = np.asarray(preview(mask({})), dtype=np.int16)
    h, w = base.shape[:2]
    # inside: the middle of the rectangle; outside: well clear of its edge (clarity/blur reach a few px).
    inside = (slice(int(h * 0.38), int(h * 0.62)), slice(int(w * 0.38), int(w * 0.62)))
    outside = (slice(0, int(h * 0.12)), slice(0, w))
    table = {}
    for name, adjustments in SWEEP.items():
        try:
            image = np.asarray(preview(mask(adjustments)), dtype=np.int16)
        except RuntimeError as error:
            table[name] = {"error": str(error)[:200]}
            continue
        delta = np.abs(image - base)
        table[name] = {"inside_mean_abs": round(float(delta[inside].mean()), 3),
                       "outside_mean_abs": round(float(delta[outside].mean()), 3)}
    evidence["module_sweep"] = table
    inert = [k for k, v in table.items() if "error" in v or v["inside_mean_abs"] < 0.3]
    leaking = [k for k, v in table.items() if "error" not in v and v["outside_mean_abs"] > 0.3]
    evidence["cases"].append({"name": "module-sweep-inert", "ok": True, "no_visible_effect_inside_mask": inert})
    evidence["cases"].append({"name": "module-sweep-leak", "ok": not leaking, "changes_outside_mask": leaking})
    save(case / "mask-probe-evidence.json", evidence)
    smoke.step("every local adjustment inside a mask", {"inert": inert, "leaking": leaking, "table": table})


def ai_module_sweep(url, token, path, params, matte, record):
    """The same per-module check as run_module_sweep, inside an AI Foreground mask (upstream #2171 is motion blur here)."""
    import numpy as np

    def preview(adjustments):
        masks = [{"id": "ai-sweep", "name": "ai sweep", "visible": True, "invert": False, "opacity": 100,
                  "adjustments": adjustments, "subMasks": [{"id": "ai-sweep-s", "type": "ai-foreground",
                  "visible": True, "invert": False, "opacity": 100, "mode": "additive", "parameters": params}]}]
        result = rpc(url, "tools/call", {"name": "get_preview", "arguments": {
            "imagePath": path, "maxDimension": 768, "adjustmentsMode": "patch",
            "adjustments": {"masks": masks}}}, token=token)
        if result.get("isError"):
            raise RuntimeError("get_preview failed: " + str(result)[:300])
        payloads = [base64.b64decode(i["data"]) for i in result["content"] if i["type"] == "image"]
        return np.asarray(Image.open(io.BytesIO(payloads[0])).convert("RGB"), dtype=np.int16)

    base = preview({})
    h, w = base.shape[:2]
    weight = np.asarray(matte.resize((w, h), Image.BILINEAR), dtype=np.float32) / 255.0
    from PIL import ImageFilter
    core = np.asarray(Image.fromarray((weight > 0.98).astype(np.uint8) * 255).filter(ImageFilter.MinFilter(9)))
    far = np.asarray(Image.fromarray((weight < 0.02).astype(np.uint8) * 255).filter(ImageFilter.MinFilter(21)))
    table = {}
    for name in ("exposure", "contrast", "saturation", "clarity", "dehaze", "sharpness", "lumaNoiseReduction",
                 "motionBlurAmount", "pixelateAmount", "glowAmount", "hsl", "colorGrading"):
        try:
            delta = np.abs(preview(SWEEP[name]) - base)
        except RuntimeError as error:
            table[name] = {"error": str(error)[:200]}
            continue
        table[name] = {"inside_mean_abs": round(float(delta[core > 0].mean()), 3) if (core > 0).any() else None,
                       "outside_mean_abs": round(float(delta[far > 0].mean()), 3) if (far > 0).any() else None}
    record["steps"]["ai_module_sweep"] = table
