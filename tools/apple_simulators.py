"""Create disposable iPhone and iPad simulators on an Apple build host."""
import json
import os
import subprocess
from pathlib import Path


def simctl(*args):
    return subprocess.check_output(["xcrun", "simctl", *args], text=True).strip()


def available_runtimes(devices, sdk):
    """Keep runtimes for this Xcode or older, limited to our deployment target."""
    versions = []
    for runtime in devices:
        name = runtime.get("identifier", "")
        if not name.startswith("com.apple.CoreSimulator.SimRuntime.iOS-") or not runtime.get("isAvailable"):
            continue
        parts = tuple(map(int, runtime["version"].split(".")))[:2]
        if 16 <= parts[0] and parts <= sdk:
            versions.append((parts, name))
    return [name for _, name in sorted(versions, reverse=True)]


def main():
    sdk = subprocess.check_output(
        ["xcrun", "--sdk", "iphonesimulator", "--show-sdk-version"], text=True
    ).strip()
    ceiling = tuple(map(int, sdk.split(".")))[:2]

    def installed():
        listing = json.loads(simctl("list", "runtimes", "--json"))
        candidates = available_runtimes(listing["runtimes"], ceiling)
        print("iOS Simulator SDK", sdk, "available runtimes", candidates, flush=True)
        return candidates

    candidates = installed()
    if not candidates:
        subprocess.run(["xcodebuild", "-downloadPlatform", "iOS", "-buildVersion", sdk], check=True)
        candidates = installed()
    if not candidates:
        raise SystemExit("No iOS simulator runtime available for the selected Xcode")

    types = json.loads(simctl("list", "devicetypes", "-j"))["devicetypes"]
    ids = {}
    for product, key, preferences in [
        ("iPhone", "PHONE", ["iPhone 16", "iPhone 15", "iPhone 14"]),
        ("iPad", "TABLET", ["iPad (10th generation)", "iPad Air 11-inch (M2)", "iPad Pro 11-inch (M4)"]),
    ]:
        # Some images have runtime bundles but no pre-created device pairs.
        options = [item for item in types if item["name"].startswith(product)]
        options.sort(key=lambda x: preferences.index(x["name"]) if x["name"] in preferences else 99)
        if not options:
            raise SystemExit(f"No {product} device types found")
        for runtime in candidates:
            for device in options:
                try:
                    uid = simctl("create", "Paperwing " + product, device["identifier"], runtime)
                except subprocess.CalledProcessError:
                    continue
                ids[key] = uid
                print("Created", device["name"], runtime, uid)
                break
            if key in ids:
                break
        if key not in ids:
            raise SystemExit(f"No compatible {product} simulator")
    with Path(os.environ["GITHUB_ENV"]).open("a", encoding="utf-8") as out:
        for key, uid in ids.items():
            print(f"{key}={uid}", file=out)


if __name__ == "__main__":
    main()
