"""Place complete lightmap charts on equal-size pages. Pure Python for use inside and outside Blender."""

import math


def select_receivers(objects, areas, selected):
    """Leave every unselected mesh in the scene as an indirect light source or blocker."""
    subset = {
        item["id"]: float(selected[item["name"]])
        for item in objects
        if item["name"] in selected and item["id"] in areas
    }
    names = {item["name"] for item in objects if item["id"] in subset}
    if names != selected.keys():
        raise ValueError(f"Unknown or unlit receivers: {sorted(selected.keys() - names)}")
    if (
        len(names) != len(subset)
        or not subset
        or any(not math.isfinite(a) or a <= 0 for a in subset.values())
    ):
        raise ValueError("Expected unique receiver names with finite positive weights")
    return subset


def atlas_layout(areas, size, pad):
    if size < 1 or pad < 2 or not areas or any(not math.isfinite(v) or v <= 0 for v in areas.values()):
        raise ValueError(
            "Expected a positive atlas size, at least two texels of padding and positive finite weights"
        )
    # Keep complete islands inside a single page. The editor can upload
    # four full 4K tiles from an 8K bake without decoding the whole atlas.
    pages = (size + 4095) // 4096
    if size % pages:
        raise ValueError("Each lightmap page must have the same dimensions")
    tile = size // pages

    def pack(scale):
        shelves = [[0, 0, 0] for _ in range(pages * pages)]
        result = {}
        for k, area in sorted(areas.items(), key=lambda kv: -kv[1]):
            side = max(12, round(scale * math.sqrt(area)))
            width = side + pad * 2
            if width > tile:
                return None
            for page, state in enumerate(shelves):
                cursor, row, top = state
                if cursor + width > tile:
                    cursor = 0
                    row = top
                if row + width > tile:
                    continue
                x = (page % pages) * tile + cursor + pad
                y = (page // pages) * tile + row + pad
                result[k] = [side / size, side / size, x / size, y / size]
                state[:] = [cursor + width, row, max(top, row + width)]
                break
            else:
                return None
        return result

    lo, hi = 0, size
    for _ in range(18):
        mid = (lo + hi) / 2
        if pack(mid):
            lo = mid
        else:
            hi = mid
    return pack(lo)
