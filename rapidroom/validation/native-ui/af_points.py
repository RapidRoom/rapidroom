"""Native check of the autofocus-points overlay (issue #634) on the owned CC0 ILCE-7CM2 photo."""

import time

from PIL import ImageChops

# exiftool 13.55 on sony-a7c2-15mp-uncompressed.ARW: FocusLocation "4608 3072 2433 1536", FocusFrameSize "101 102".
FRAME = {"width": 4608, "height": 3072, "x": 2433, "y": 1536, "w": 101, "h": 102}


def run_af_points_checks(smoke, wait_for, baseline):
    def boxes():
        return smoke.execute("""const frame=document.querySelector('[data-testid=af-points-overlay] > div');
          if(!frame)return [];const f=frame.getBoundingClientRect();
          return [...frame.querySelectorAll('[data-af-state]')].map(e=>{const r=e.getBoundingClientRect();
            return {state:e.dataset.afState,frame:[f.left,f.top,f.width,f.height],
              box:[r.left,r.top,r.width,r.height]};});""")

    if boxes():
        raise RuntimeError("AF points are drawn before they are switched on")

    smoke.key("KeyH", "h")
    shown = wait_for(lambda: boxes() or None, "AF point overlay after pressing H")
    if [item["state"] for item in shown] != ["selected"]:
        raise RuntimeError("Expected one selected AF frame: " + str(shown))
    frame, box = shown[0]["frame"], shown[0]["box"]
    centre = ((box[0] + box[2] / 2 - frame[0]) / frame[2], (box[1] + box[3] / 2 - frame[1]) / frame[3])
    expected = (FRAME["x"] / FRAME["width"], FRAME["y"] / FRAME["height"])
    # The default camera crop can trim the frame a little; the box stays within a few percent.
    if max(abs(centre[0] - expected[0]), abs(centre[1] - expected[1])) > 0.03:
        raise RuntimeError(f"AF frame centre {centre} is not near the recorded {expected}")
    smoke.step("H shows the camera's AF frame", {"boxes": shown, "centre": centre, "expected": expected})
    time.sleep(0.5)
    on = smoke.capture("af-points-on")
    smoke.step("AF overlay screenshot", {"capture": str(on.relative_to(smoke.case))})

    smoke.key("KeyH", "h")
    wait_for(lambda: not boxes(), "AF point overlay off after pressing H again")
    after = smoke.stable_preview("af-points-off")
    if ImageChops.difference(smoke.crop(baseline), smoke.crop(after)).getbbox() is not None:
        raise RuntimeError("Switching AF points on and off changed the native preview pixels")
    smoke.step("overlay is not part of the render", {"preview_identical": True})
