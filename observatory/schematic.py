"""Native Elodin 3D Observatory Schematic for `aleph-lockstep` (elodin.ui KDL).

Overlays three synchronized quadcopter traces from Blind Sealed real flight `bf_2026_fpvpidlab_04`:
  - `real_quad` (Teal): Real physical Betaflight 4.5.2 quadcopter (1,831 deg/s freestyle)
  - `stock_sitl` (Coral): Stock betaflight-sitl baseline (`twin_gen0_stock_sitl`)
  - `meta_v1` (Amber): Self-modified Meta v1 evolved twin (48 B DTCM, ARM64 == Cortex-M7 == WASM32)
"""

from __future__ import annotations

import elodin.ui as ui


def _quad_body(entity: str, rgb: tuple[int, int, int]) -> list[ui.Object3D]:
    col = ui.color(rgb[0], rgb[1], rgb[2], 235)
    return [
        ui.object_3d(
            f"{entity}.world_pos",
            mesh=ui.box(x=0.46, y=0.46, z=0.09, color=col),
        ),
        ui.line_3d(
            f"{entity}.world_pos",
            color=col,
            line_width=3.0,
            perspective=False,
        ),
    ]


def build():
    objs: list[ui.Object3D] = []
    objs.extend(_quad_body("real_quad", (63, 181, 168)))     # Teal: real hardware
    objs.extend(_quad_body("stock_sitl", (223, 94, 75)))     # Coral: stock SITL gen_000
    objs.extend(_quad_body("meta_v1", (227, 160, 56)))       # Amber: Meta v1 champion

    layout = ui.hsplit(
        ui.viewport(
            name="Real Quadcopter (Teal) vs. Stock SITL (Coral) vs. Meta v1 Twin (Amber)",
            pos="real_quad.world_pos + (0,0,0,0, -3.2,-3.2,2.1)",
            look_at="real_quad.world_pos",
            fov=48.0,
            show_grid=True,
            show_view_cube=True,
            active=True,
            share=0.60,
        ),
        ui.vsplit(
            ui.graph(
                "real_quad.roll_dps, stock_sitl.roll_dps, meta_v1.roll_dps",
                name="Roll Rate (deg/s) - Real vs. Stock vs. Meta v1",
            ),
            ui.graph(
                "real_quad.pitch_dps, stock_sitl.pitch_dps, meta_v1.pitch_dps",
                name="Pitch Rate (deg/s) - Real vs. Stock vs. Meta v1",
            ),
            ui.graph(
                "stock_sitl.err_dps, meta_v1.err_dps",
                name="Instantaneous 3-Axis Rate Error (deg/s) - Stock vs. Meta v1",
            ),
            share=0.40,
        ),
    )
    return ui.schematic(layout, *objs, coordinate=ui.coordinate(frame="ENU"))


if __name__ == "__main__":
    print(build().emit_kdl())
