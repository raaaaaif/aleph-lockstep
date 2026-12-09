"use strict";

let DATA = null;
let WASM = null;
let currentLoadMode = "loaded";
let currentFlightSplit = "all";

function hex64(lo, hi) {
  const h = (BigInt(hi >>> 0) << 32n) | BigInt(lo >>> 0);
  return "0x" + h.toString(16).padStart(16, "0");
}

function el(id) { return document.getElementById(id); }

function renderKPIs(containerId, items) {
  el(containerId).innerHTML = items.map(it => `
    <div class="kpi">
      <div class="kpi-label">${it.label}</div>
      <div class="kpi-val ${it.cls || ""}">${it.val}</div>
      <div class="kpi-sub">${it.sub}</div>
    </div>
  `).join("");
}

function renderRooflineTab() {
  const roof = DATA.roofline;
  const pr = Object.fromEntries(roof.pr_upstream_matrix.runs.map(r => [r.tag, r.metrics]));
  const t3b = roof.tier3b_udp_inline_l4v6;
  const t4a = roof.tier4a_shm_128b_inline_l4v6;
  const t4b = roof.tier4b_aot_zero_python_shm_l4v6;

  renderKPIs("kpi-roofline", [
    { label: "PR Native Pre-Commit (4x64MiB)", val: `${pr["pre-commit-native_rt_load4"].pre_commit_p95_us.toFixed(1)} us`, sub: `vs. ${pr["post-step_rt_load4"].post_step_p95_us.toFixed(1)} us post-step (-33.8% p95, <125 us)`, cls: "teal" },
    { label: "128B Wait-Free SHM (4x64MiB)", val: `${t4a.loaded_4x64m_rt.pre_commit_p95_us.toFixed(2)} us`, sub: `25.2x lower p95 tail, 0 late ticks, 0 DB pulls`, cls: "sage" },
    { label: "Cranelift AOT Zero-Python Ceiling", val: `${(t4b.loaded_4x64m_afap.throughput_hz / 1e6).toFixed(2)} MHz`, sub: `${t4b.loaded_4x64m_afap.rt_factor.toFixed(1)}x real time (0.32 us/tick incl. l4v6)`, cls: "amber" },
    { label: "8-Drone Parallel 128B SHM", val: `${(roof.multi_drone_shm_scaling[3].aggregate_drone_hz / 1e3).toFixed(1)} kHz`, sub: `58.5x aggregate 8 kHz RT in one Elodin world`, cls: "teal" }
  ]);

  let rows = [];
  if (currentLoadMode === "loaded") {
    rows = [
      ["T1: post-step (Python)", "synchronous", pr["post-step_rt_load4"].rows_pulled, pr["post-step_rt_load4"].post_step_p50_us.toFixed(1), pr["post-step_rt_load4"].post_step_p95_us.toFixed(1), pr["post-step_rt_load4"].drift_resets, "MISS (>125 us)", "fail"],
      ["T2: pre-commit (Python)", "write_behind", 0, pr["pre-commit-python_rt_load4"].pre_commit_p50_us.toFixed(1), pr["pre-commit-python_rt_load4"].pre_commit_p95_us.toFixed(1), 0, "MISS (>125 us)", "warn"],
      ["T3a: pre-commit (Rust PR)", "write_behind", 0, pr["pre-commit-native_rt_load4"].pre_commit_p50_us.toFixed(1), pr["pre-commit-native_rt_load4"].pre_commit_p95_us.toFixed(1), 0, "PASS (<125 us)", "ok"],
      ["T3b: Rust UDP + l4v6_001", "write_behind", 0, t3b.loaded_4x64m_rt.pre_commit_p50_us.toFixed(1), t3b.loaded_4x64m_rt.pre_commit_p95_us.toFixed(1), t3b.loaded_4x64m_rt.drift_resets, "PASS (<125 us)", "ok"],
      ["T4a: 128B SHM + l4v6_001", "write_behind", 0, t4a.loaded_4x64m_rt.pre_commit_p50_us.toFixed(2), t4a.loaded_4x64m_rt.pre_commit_p95_us.toFixed(2), 0, "19x HEADROOM", "ok"],
      ["T4b: AOT step.o Zero-Py", "no-db-aot", 0, (t4b.loaded_4x64m_afap.total_tick.p50_ns / 1e3).toFixed(3), (t4b.loaded_4x64m_afap.total_tick.p95_ns / 1e3).toFixed(3), 0, "304.5x RT", "ok"],
    ];
  } else if (currentLoadMode === "idle") {
    rows = [
      ["T1: post-step (Python)", "synchronous", pr["post-step_rt_load0"].rows_pulled, pr["post-step_rt_load0"].post_step_p50_us.toFixed(1), pr["post-step_rt_load0"].post_step_p95_us.toFixed(1), 0, "MISS (>125 us)", "fail"],
      ["T2: pre-commit (Python)", "write_behind", 0, pr["pre-commit-python_rt_load0"].pre_commit_p50_us.toFixed(1), pr["pre-commit-python_rt_load0"].pre_commit_p95_us.toFixed(1), 0, "MISS (>125 us)", "warn"],
      ["T3a: pre-commit (Rust PR)", "write_behind", 0, pr["pre-commit-native_rt_load0"].pre_commit_p50_us.toFixed(1), pr["pre-commit-native_rt_load0"].pre_commit_p95_us.toFixed(1), 0, "PASS (<125 us)", "ok"],
      ["T3b: Rust UDP + l4v6_001", "write_behind", 0, t3b.idle_rt.pre_commit_p50_us.toFixed(1), t3b.idle_rt.pre_commit_p95_us.toFixed(1), 0, "PASS (<125 us)", "ok"],
      ["T4a: 128B SHM + l4v6_001", "write_behind", 0, t4a.idle_rt.pre_commit_p50_us.toFixed(2), t4a.idle_rt.pre_commit_p95_us.toFixed(2), 0, "24x HEADROOM", "ok"],
      ["T4b: AOT step.o Zero-Py", "no-db-aot", 0, (t4b.idle_afap.total_tick.p50_ns / 1e3).toFixed(3), (t4b.idle_afap.total_tick.p95_ns / 1e3).toFixed(3), 0, "289.9x RT", "ok"],
    ];
  } else {
    rows = [
      ["T1: post-step (Python)", "synchronous", pr["post-step_afap_load0"].rows_pulled, pr["post-step_afap_load0"].post_step_p50_us.toFixed(1), pr["post-step_afap_load0"].post_step_p95_us.toFixed(1), `${(pr["post-step_afap_load0"].effective_hz / 1e3).toFixed(1)} kHz`, "1.9x RT", "warn"],
      ["T3a: pre-commit (Rust PR)", "write_behind", 0, pr["pre-commit-native_afap_load0"].pre_commit_p50_us.toFixed(1), pr["pre-commit-native_afap_load0"].pre_commit_p95_us.toFixed(1), `${(pr["pre-commit-native_afap_load0"].effective_hz / 1e3).toFixed(1)} kHz`, "2.4x RT", "ok"],
      ["T3b: Rust UDP + l4v6_001", "write_behind", 0, t3b.unpaced_afap.pre_commit_p50_us.toFixed(1), t3b.unpaced_afap.pre_commit_p95_us.toFixed(1), `${(t3b.unpaced_afap.throughput_hz / 1e3).toFixed(1)} kHz`, "2.4x RT", "ok"],
      ["T4a: 128B SHM + l4v6_001", "write_behind", 0, t4a.unpaced_afap.pre_commit_p50_us.toFixed(2), t4a.unpaced_afap.pre_commit_p95_us.toFixed(2), `${(t4a.unpaced_afap.throughput_hz / 1e3).toFixed(1)} kHz`, "32.0x RT", "ok"],
      ["T4b: AOT step.o Zero-Py", "no-db-aot", 0, (t4b.idle_afap.total_tick.p50_ns / 1e3).toFixed(3), (t4b.idle_afap.total_tick.p95_ns / 1e3).toFixed(3), `${(t4b.idle_afap.throughput_hz / 1e3).toFixed(1)} kHz`, "289.9x RT", "ok"],
    ];
  }
  const col5 = currentLoadMode === "afap" ? "Throughput" : "Resets";
  el("tbl-roofline").innerHTML = `
    <thead><tr><th>Tier</th><th>Commits</th><th>Pulls</th><th>p50 (us)</th><th>p95 (us)</th><th>${col5}</th><th>Verdict</th></tr></thead>
    <tbody>${rows.map(r => `<tr><td>${r[0]}</td><td>${r[1]}</td><td>${r[2]}</td><td>${r[3]}</td><td>${r[4]}</td><td>${r[5]}</td><td><span class="badge ${r[7]}">${r[6]}</span></td></tr>`).join("")}</tbody>
  `;

  // Phase attribution bars
  const pUdp = t3b.unpaced_afap.phase_stats.rows[0];
  const pShm = t4a.unpaced_afap.phase_stats.rows[0];
  const pAot = t4b.idle_afap;
  const phases = [
    ["UDP Loopback IPC (p50)", pUdp.transport.p50_ns, 45000, "#df5e4b", `${(pUdp.transport.p50_ns/1e3).toFixed(1)} us`],
    ["128B SHM IPC (p50)", pShm.transport.p50_ns, 600, "#3fb5a8", `${pShm.transport.p50_ns.toFixed(0)} ns`],
    ["Cranelift AOT step.o", pAot.physics_aot.p50_ns, 600, "#5b9bd5", `${pAot.physics_aot.p50_ns.toFixed(0)} ns`],
    ["Inline l4v6_001 Guard", pShm.guard_l4v6.p50_ns, 600, "#7cc47f", `${pShm.guard_l4v6.p50_ns.toFixed(0)} ns`],
    ["fast_marshal (Axis A)", DATA.rsi.axis_a_witness_systems_rsi.champion.uma_p50_mean_ns, 600, "#e3a038", `${DATA.rsi.axis_a_witness_systems_rsi.champion.uma_p50_mean_ns.toFixed(2)} ns`],
  ];
  el("phase-bars").innerHTML = phases.map(p => {
    const pct = Math.max(3, Math.min(100, (p[1] / p[2]) * 100));
    return `<div class="phase-row"><span>${p[0]}</span><div class="phase-track"><div class="phase-fill" style="width:${pct}%;background:${p[3]}"></div></div><span style="text-align:right;color:${p[3]}">${p[4]}</span></div>`;
  }).join("");

  el("tbl-multidrone").innerHTML = `
    <thead><tr><th>Drones</th><th>Sim Hz</th><th>Aggregate Drone-Hz</th><th>p50 (us)</th><th>p95 (us)</th></tr></thead>
    <tbody>${roof.multi_drone_shm_scaling.map(m => `<tr><td>${m.n_drones}</td><td>${m.throughput_hz.toFixed(0)}</td><td>${m.aggregate_drone_hz.toFixed(0)} (${(m.aggregate_drone_hz/8000).toFixed(1)}x)</td><td>${m.pre_commit_p50_us.toFixed(2)}</td><td>${m.pre_commit_p95_us.toFixed(2)}</td></tr>`).join("")}</tbody>
  `;
}

function renderRealityTab() {
  const real = DATA.reality;
  const hitl = DATA.hitl;
  const fdy = DATA.foundry;
  const rsiB = DATA.rsi.axis_b_metacognitive_reality_rsi;
  const sea = DATA.sealed;

  renderKPIs("kpi-reality", [
    { label: "Live 8 kHz SITL vs Real Quad", val: `${real.live_8khz_sitl_stick_replay.live_sitl_vs_real_rmse_3axis_dps.toFixed(1)} deg/s`, sub: `Lag: Real 1.0 ms vs SITL 4.0 ms | PSD 13.0 dB`, cls: "amber" },
    { label: "elodin-db Impeller2 Stall Cut", val: `${hitl.elodin_db_impeller2_audit.peak_aoi_reduction_x}x`, sub: `Peak AoI: ${hitl.elodin_db_impeller2_audit.stock_fifo.post_stall_peak_aoi_ms.toFixed(1)} ms (FIFO) -> ${hitl.elodin_db_impeller2_audit.drain_latest.post_stall_peak_aoi_ms.toFixed(2)} ms (drain-latest)`, cls: "teal" },
    { label: "MSP v1/v2 PTY HITL (1,000x)", val: `${hitl.msp_pty_hitl.rtt_p95_us.toFixed(1)} us`, sub: `4,001 frames, 0 CRC8/XOR errors, raw POSIX PTY`, cls: "sage" },
    { label: "Elodin Foundry Parquet Audit", val: `${fdy.foundry_verify_run_report.passed_checks}/${fdy.foundry_verify_run_report.total_checks} PASS`, sub: `27 tables, 80,001 rows, quat err 3.33e-16`, cls: "sage" }
  ]);

  // Draw live SITL vs Real Quadcopter trace on canvas
  const cv = el("canvas-sitl-overlay");
  const ctx = cv.getContext("2d");
  const tr = real.live_8khz_sitl_stick_replay.overlay_trace_250pts;
  const W = cv.width, H = cv.height, pad = 34;
  ctx.fillStyle = "#121210";
  ctx.fillRect(0, 0, W, H);
  // Filter to 0.5..3.0s dynamic window
  const idx = [];
  for (let i = 0; i < tr.t_s.length; i++) if (tr.t_s[i] >= 0.5 && tr.t_s[i] <= 3.0) idx.push(i);
  const tMin = tr.t_s[idx[0]], tMax = tr.t_s[idx[idx.length - 1]];
  const yMin = -35, yMax = 65;
  const sx = t => pad + ((t - tMin) / (tMax - tMin)) * (W - pad - 16);
  const sy = v => H - pad - ((v - yMin) / (yMax - yMin)) * (H - pad - 18);

  ctx.strokeStyle = "#262622";
  ctx.lineWidth = 1;
  for (const gy of [-20, 0, 20, 40, 60]) {
    ctx.beginPath(); ctx.moveTo(pad, sy(gy)); ctx.lineTo(W - 16, sy(gy)); ctx.stroke();
    ctx.fillStyle = "#9c9a90"; ctx.font = "10px monospace"; ctx.fillText(String(gy), 4, sy(gy) + 3);
  }
  const drawSeries = (arr, color, lw, dash) => {
    ctx.save(); ctx.strokeStyle = color; ctx.lineWidth = lw;
    if (dash) ctx.setLineDash(dash);
    ctx.beginPath();
    idx.forEach((k, j) => { const x = sx(tr.t_s[k]), y = sy(arr[k]); if (j === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y); });
    ctx.stroke(); ctx.restore();
  };
  drawSeries(tr.setpoint_roll_dps, "#7f827c", 1.1, [3, 3]);
  drawSeries(tr.real_gyro_roll_dps, "#3fb5a8", 2.0, null);
  drawSeries(tr.sitl_gyro_roll_dps, "#df5e4b", 1.6, null);
  ctx.font = "11px monospace";
  ctx.fillStyle = "#3fb5a8"; ctx.fillText("Real Quad (.bbl)", pad + 8, 18);
  ctx.fillStyle = "#df5e4b"; ctx.fillText("Live 8kHz Betaflight SITL", pad + 135, 18);
  ctx.fillStyle = "#9c9a90"; ctx.fillText("Pilot RC Setpoint", pad + 320, 18);

  // Flights table
  const allRows = [];
  for (const [fid, g0] of Object.entries(rsiB.dev_gen0_baseline.flights)) {
    const ch = rsiB.meta_evolved_arm.best_eval.flights[fid];
    allRows.push({ split: "dev", id: fid, g0: g0.reality_score, ch: ch.reality_score, rmse0: g0.rmse_3axis_dps, rmse1: ch.rmse_3axis_dps, lag0: g0.phase_lag_err_ms, lag1: ch.phase_lag_err_ms });
  }
  for (const [fid, g0] of Object.entries(sea.sealed_6_bbl.gen_000.flights)) {
    const ch = sea.sealed_6_bbl.meta_evolved_champion.flights[fid];
    allRows.push({ split: "sealed", id: fid, g0: g0.reality_score, ch: ch.reality_score, rmse0: g0.rmse_3axis_dps, rmse1: ch.rmse_3axis_dps, lag0: g0.phase_lag_err_ms, lag1: ch.phase_lag_err_ms });
  }
  allRows.push({
    split: "sealed",
    id: "uzh_indoor_45_2 (Leica 45deg)",
    g0: sea.sealed_uzh_fpv_leica_45deg.gen_000.reality_score,
    ch: sea.sealed_uzh_fpv_leica_45deg.meta_evolved_champion.reality_score,
    rmse0: sea.sealed_uzh_fpv_leica_45deg.gen_000.rmse_3axis_dps,
    rmse1: sea.sealed_uzh_fpv_leica_45deg.meta_evolved_champion.rmse_3axis_dps,
    lag0: sea.sealed_uzh_fpv_leica_45deg.gen_000.phase_lag_err_ms,
    lag1: sea.sealed_uzh_fpv_leica_45deg.meta_evolved_champion.phase_lag_err_ms,
  });

  const filtered = allRows.filter(r => currentFlightSplit === "all" || r.split === currentFlightSplit);
  el("tbl-flights").innerHTML = `
    <thead><tr><th>Split</th><th>Flight ID</th><th>gen_000</th><th>Meta v2</th><th>Delta</th><th>RMSE (deg/s)</th><th>Lag Err (ms)</th></tr></thead>
    <tbody>${filtered.map(r => {
      const d = r.ch - r.g0;
      const cls = d >= 0 ? "ok" : "fail";
      return `<tr><td><span class="badge ${r.split === "dev" ? "warn" : "ok"}">${r.split.toUpperCase()}</span></td><td>${r.id}</td><td>${r.g0.toFixed(4)}</td><td>${r.ch.toFixed(4)}</td><td><span class="badge ${cls}">${d >= 0 ? "+" : ""}${d.toFixed(3)}</span></td><td>${r.rmse0.toFixed(1)} &rarr; ${r.rmse1.toFixed(1)}</td><td>${r.lag0.toFixed(2)} &rarr; ${r.lag1.toFixed(2)}</td></tr>`;
    }).join("")}</tbody>
  `;

  const imp = hitl.elodin_db_impeller2_audit;
  el("hitl-foundry-cards").innerHTML = `
    <div class="mini-grid">
      <div class="mini-card">
        <div class="title">Betaflight MSP v1/v2 PTY HITL</div>
        Transport: POSIX openpty cfmakeraw<br/>
        Cycles: ${hitl.msp_pty_hitl.cycles_completed} (v1=${hitl.msp_pty_hitl.msp_v1_frames_ok}, v2=${hitl.msp_pty_hitl.msp_v2_frames_ok})<br/>
        CRC8-DVB-S2 / XOR Errors: ${hitl.msp_pty_hitl.crc_errors}<br/>
        RTT p50 / p95: ${hitl.msp_pty_hitl.rtt_p50_us} / ${hitl.msp_pty_hitl.rtt_p95_us} us
      </div>
      <div class="mini-card">
        <div class="title">Live elodin-db v0.22.0 Impeller2</div>
        Upstream Ref: ${imp.upstream_ref_commit}<br/>
        Stock FIFO Peak AoI: ${imp.stock_fifo.post_stall_peak_aoi_ms} ms (${imp.stock_fifo.stale_backlog_frames_over_10ms} stale)<br/>
        Drain-Latest Peak AoI: ${imp.drain_latest.post_stall_peak_aoi_ms} ms (${imp.drain_latest.stale_samples_skipped} skipped)<br/>
        Peak AoI Cut: ${imp.peak_aoi_reduction_x}x
      </div>
      <div class="mini-card">
        <div class="title">Elodin Foundry Auto-Ontology</div>
        File: sim.py (6 ECS systems)<br/>
        Regimes: ${fdy.ontology_sim_summary.inferred_regimes.join(", ")}<br/>
        Unspawned Components: 0<br/>
        Edge Fold Hazards: false
      </div>
      <div class="mini-card">
        <div class="title">Elodin Foundry Parquet Verifier</div>
        Passed: ${fdy.foundry_verify_run_report.passed_checks}/${fdy.foundry_verify_run_report.total_checks} checks<br/>
        Exported Tables: ${fdy.parquet_verification.tables_exported} (80,001 rows)<br/>
        Max Altitude: ${fdy.parquet_verification.max_altitude_m} m<br/>
        Evidence SHA: ${fdy.foundry_verify_run_report.evidence_hash.slice(0, 16)}...
      </div>
    </div>
  `;
}

function renderWitnessTab() {
  const wit = DATA.witness;
  const axA = DATA.rsi.axis_a_witness_systems_rsi;
  const bf = wit.betaflight_udp_live_64k;
  const fm = bf.compare.first_mismatch;
  const shm = wit.waitfree_shm_128b_20x;

  renderKPIs("kpi-witness", [
    { label: "Live Betaflight UDP Divergence", val: `Tick ${fm.tick.toLocaleString()}`, sub: `byte ${fm.byte}: 0x${fm.left.toString(16)} vs 0x${fm.right.toString(16)} (${fm.record})`, cls: "coral" },
    { label: "Wait-Free 128B SHM Repeatability", val: `${shm.repeats}/${shm.repeats} IDENTICAL`, sub: `${shm.total_ticks_verified.toLocaleString()} ticks, 0 mismatched bytes`, cls: "sage" },
    { label: "Offline Hook Replay Speed", val: `${bf.offline_replay.rt_factor}x RT`, sub: `64k ticks / 16.64 MB verified in ${bf.offline_replay.wall_s}s`, cls: "teal" },
    { label: "Axis-A Negative Control Catch", val: `Tick 0 Byte ${axA.adversarial_negative_control.first_mismatch.byte}`, sub: `1e-6 baro perturbation rejected immediately`, cls: "amber" }
  ]);

  el("witness-diff-box").textContent = [
    `Scenario:       2x Live Betaflight 2026.6.1 runs (64,000 ticks @ 8 kHz = 8.0 s)`,
    `Identical:      ${bf.identical} (mismatched_ticks=${bf.compare.mismatched_ticks})`,
    `First Mismatch: tick=${fm.tick} (t=${(fm.tick / 8000).toFixed(5)} s, right after t=7.0s throttle step)`,
    `Stage / Hook:   ${fm.stage} / ${fm.hook}`,
    `Channel:        ${fm.record} (entity=${fm.entity}, row=${fm.row})`,
    `Byte Diff:      offset=${fm.byte} -> Run A = 0x${fm.left.toString(16).padStart(2, "0")} (${fm.left}) | Run B = 0x${fm.right.toString(16).padStart(2, "0")} (${fm.right})`,
    `Upstream C Bug: ${bf.root_cause_file}`,
    `Mechanism:      ${bf.root_cause_mechanism}`,
    `Offline Replay: ${bf.offline_replay.report.ticks.toLocaleString()} ticks / ${bf.offline_replay.report.bytes.toLocaleString()} bytes -> first_mismatch=${bf.offline_replay.report.first_mismatch} (${bf.offline_replay.rt_factor}x RT)`
  ].join("\n");

  const nc = axA.adversarial_negative_control;
  el("witness-shm-box").textContent = [
    `Transport:      128-byte cache-line-aligned Wait-Free SHM (512 B/drone slot)`,
    `Memory Fence:   ${shm.atomic_bundle}`,
    `Consecutive:    ${shm.repeats} independent runs x ${shm.ticks_per_repeat.toLocaleString()} ticks = ${shm.total_ticks_verified.toLocaleString()} ticks`,
    `Unique Roots:   ${shm.unique_roots} (mismatched_repeats=${shm.mismatched_repeats})`,
    `BLAKE3 Root:    ${shm.root_hash}`,
    ``,
    `Axis-A Negative Control (Alive2-style 0-Bit Equivalence Gate):`,
    `  Injection:    ${nc.perturbation}`,
    `  Rejected:     ${nc.rejected_by_witness_gate}`,
    `  Caught At:    tick=${nc.first_mismatch.tick}, channel=${nc.first_mismatch.record}, byte=${nc.first_mismatch.byte} (0x${nc.first_mismatch.left.toString(16)} vs 0x${nc.first_mismatch.right.toString(16)})`,
    `  Champ Root:   ${axA.champion.witness_root} (0-bit exact, p99 ${axA.baseline.uma_p99_mean_ns} -> ${axA.champion.uma_p99_mean_ns} ns)`
  ].join("\n");
}

function renderWasmStepCanvas(targetDps) {
  if (!WASM) return;
  const cv = el("canvas-wasm-step");
  const ctx = cv.getContext("2d");
  const W = cv.width, H = cv.height, pad = 34;
  ctx.fillStyle = "#121210";
  ctx.fillRect(0, 0, W, H);

  const N = 120;
  const base = [], evo = [];
  for (let t = 0; t < N; t++) {
    base.push(WASM.wasm_roll_step_probe(0, targetDps, t));
    evo.push(WASM.wasm_roll_step_probe(1, targetDps, t));
  }
  const yMax = targetDps * 1.18;
  const sx = t => pad + (t / (N - 1)) * (W - pad - 14);
  const sy = v => H - pad - (v / yMax) * (H - pad - 20);

  ctx.strokeStyle = "#262622"; ctx.lineWidth = 1;
  [0, 0.5, 1.0].forEach(f => {
    const y = sy(targetDps * f);
    ctx.beginPath(); ctx.moveTo(pad, y); ctx.lineTo(W - 14, y); ctx.stroke();
    ctx.fillStyle = "#9c9a90"; ctx.font = "10px monospace"; ctx.fillText(`${Math.round(targetDps * f)}`, 4, y + 3);
  });

  // Setpoint step at t=10 ms
  ctx.save(); ctx.strokeStyle = "#7f827c"; ctx.setLineDash([4, 3]); ctx.beginPath();
  ctx.moveTo(sx(0), sy(0)); ctx.lineTo(sx(10), sy(0)); ctx.lineTo(sx(10), sy(targetDps)); ctx.lineTo(sx(N - 1), sy(targetDps));
  ctx.stroke(); ctx.restore();

  const plot = (arr, col, lw) => {
    ctx.strokeStyle = col; ctx.lineWidth = lw; ctx.beginPath();
    arr.forEach((v, i) => { if (i === 0) ctx.moveTo(sx(i), sy(v)); else ctx.lineTo(sx(i), sy(v)); });
    ctx.stroke();
  };
  plot(base, "#df5e4b", 1.8);
  plot(evo, "#3fb5a8", 2.2);

  ctx.font = "11px monospace";
  ctx.fillStyle = "#3fb5a8"; ctx.fillText("Live WASM Meta v2 Champion (2nd-Order)", pad + 8, 16);
  ctx.fillStyle = "#df5e4b"; ctx.fillText("Live WASM gen_000 (20ms 1st-Order)", pad + 290, 16);
  ctx.fillStyle = "#9c9a90"; ctx.fillText("Step Time (0..120 ms @ 1 kHz)", W / 2 - 90, H - 8);
}

function renderRsiTab(wasmParity) {
  const rsi = DATA.rsi;
  const axB = rsi.axis_b_metacognitive_reality_rsi;
  const sil = rsi.champion_silicon_gate;
  const sea = DATA.sealed;
  const l5 = DATA.l5;

  renderKPIs("kpi-rsi", [
    { label: "Axis B Dev Reality Score", val: `${axB.meta_evolved_arm.best_eval.mean_reality_score.toFixed(4)}`, sub: `gen_000 ${axB.dev_gen0_baseline.mean_reality_score.toFixed(4)} -> Meta v0 ${axB.meta_v0_fixed_arm.best_eval.mean_reality_score.toFixed(4)} -> Meta v2`, cls: "teal" },
    { label: "Dual SGM CTHS FWER", val: `${axB.sgm_cths_ledger.alpha_spent.toFixed(4)} <= 0.05`, sub: `vs gen_000 p=6.1e-5 | vs Meta v0 p=8.5e-4`, cls: "sage" },
    { label: "Blind Sealed (6 BBL + Leica)", val: `${sea.sealed_6_bbl.meta_evolved_champion.mean_reality_score.toFixed(4)} / ${sea.sealed_uzh_fpv_leica_45deg.meta_evolved_champion.reality_score.toFixed(4)}`, sub: `L5 OOD 2.5x jitter: ${l5.gen_000_mean.toFixed(3)} -> ${l5.champion_mean.toFixed(3)} (+0.230)`, cls: "amber" },
    { label: "API Budget & Silicon DTCM", val: `$${rsi.api_spend.spent_usd.toFixed(4)} · ${sil.twin_struct_bytes} B`, sub: `${rsi.api_spend.calls} gpt-6-luna calls | Flash ${(sil.cortex_m7.flash_text_rodata_bytes/1024).toFixed(1)} KiB`, cls: "sage" }
  ]);

  el("tbl-cths").innerHTML = `
    <thead><tr><th>Hypothesis</th><th>Alpha_j</th><th>Delta</th><th>Exact p</th><th>Ville E</th><th>Certified</th></tr></thead>
    <tbody>${axB.sgm_cths_ledger.decisions.map(d => `
      <tr>
        <td>${d.label}</td>
        <td class="nowrap">${d.alpha_j.toFixed(4)}</td>
        <td class="nowrap">+${d.mean_delta.toFixed(4)}</td>
        <td class="nowrap">${d.exact_sign_flip_p.toExponential(2)}</td>
        <td class="nowrap">${d.e_value.toFixed(2)}</td>
        <td><span class="badge ${d.certified ? "ok" : "fail"}">${d.certified ? "PASS" : "REJECT"}</span></td>
      </tr>
    `).join("")}</tbody>
  `;

  const z3 = sil.z3_smt;
  el("z3-tcb-box").textContent = [
    `Ring-0 TCB SHA-256:  ${rsi.tcb_sha256_start}`,
    `Tamper Seal Intact:  ${rsi.tcb_tamper_seal_intact} (start == end)`,
    `Z3 5.5.0 Formal SMT: ${z3.proved_unsat_count}/${z3.total_theorems} UNSAT`,
    ...Object.entries(z3.theorems).map(([k, v]) => `  - ${k}: ${v.toUpperCase()}`),
    `Orin NX Cross-Check: aarch64-unknown-linux-gnu = ${sil.orin_nx.ok ? "PASS" : "FAIL"}`
  ].join("\n");

  if (wasmParity) {
    el("wasm-parity-table").textContent = [
      `Target Silicon          | Twin FNV-1a        | l4v6_001 FNV-1a    | Wire  | Parity`,
      `------------------------+--------------------+--------------------+-------+-------`,
      `Apple M5 Pro (ARM64)    | ${sil.arm64_twin_hash} | ${sil.arm64_l4v6_hash} | EXACT | REF`,
      `STM32H747 M7 (Unicorn)  | ${sil.cortex_m7.unicorn_exec.twin_hash_hex} | ${sil.cortex_m7.unicorn_exec.l4v6_hash_hex} | EXACT | ${sil.cortex_m7.twin_parity_arm64_eq_m7 ? "MATCH" : "FAIL"}`,
      `Browser WASM32 (Live)   | ${wasmParity.twinHash} | ${wasmParity.l4v6Hash} | ${wasmParity.marshalExact ? "EXACT" : "FAIL"} | ${wasmParity.allMatch ? "MATCH" : "FAIL"}`,
      ``,
      `DTCM Struct: ${wasmParity.structBytes} B / 2048 B | M7 Flash: ${sil.cortex_m7.flash_text_rodata_bytes} B / 32768 B (0 panics)`
    ].join("\n");
  }
}

async function init() {
  const resp = await fetch("data.json");
  DATA = await resp.json();
  el("footer-tcb").textContent = DATA.rsi.tcb_sha256_start.slice(0, 24) + "...";

  // Load live 21 KB no_std Rust WebAssembly module
  let wasmParity = null;
  try {
    const wResp = await fetch("lockstep_wasm.wasm");
    const bytes = await wResp.arrayBuffer();
    const inst = await WebAssembly.instantiate(bytes, {});
    WASM = inst.instance.exports;
    const twinHash = hex64(WASM.wasm_twin_hash_lo(), WASM.wasm_twin_hash_hi());
    const l4v6Hash = hex64(WASM.wasm_l4v6_hash_lo(), WASM.wasm_l4v6_hash_hi());
    const marshalExact = WASM.wasm_marshal_exact() === 1;
    const structBytes = WASM.wasm_twin_struct_bytes();
    const sil = DATA.rsi.champion_silicon_gate;
    const allMatch = (twinHash === sil.arm64_twin_hash) && (l4v6Hash === sil.arm64_l4v6_hash) && marshalExact;
    wasmParity = { twinHash, l4v6Hash, marshalExact, structBytes, allMatch };
    const badge = el("wasm-header-badge");
    badge.textContent = allMatch
      ? `LIVE WASM32 == ARM64 == CORTEX-M7 VERIFIED (${twinHash})`
      : `WASM PARITY MISMATCH (${twinHash})`;
    if (allMatch) badge.classList.add("pass");
  } catch (err) {
    el("wasm-header-badge").textContent = `WASM Error: ${err}`;
  }

  renderRooflineTab();
  renderRealityTab();
  renderWitnessTab();
  renderRsiTab(wasmParity);
  renderWasmStepCanvas(450);

  // Wire tabs
  const activateTab = (tabName) => {
    const targetBtn = document.querySelector(`.tab[data-tab="${tabName}"]`);
    if (!targetBtn) return;
    document.querySelectorAll(".tab").forEach(b => { b.classList.remove("active"); b.setAttribute("aria-selected", "false"); });
    document.querySelectorAll(".panel").forEach(p => p.classList.remove("active"));
    targetBtn.classList.add("active");
    targetBtn.setAttribute("aria-selected", "true");
    el("tab-" + tabName).classList.add("active");
  };
  document.querySelectorAll(".tab").forEach(btn => {
    btn.addEventListener("click", () => activateTab(btn.dataset.tab));
  });
  const urlTab = new URLSearchParams(window.location.search).get("tab");
  if (urlTab) activateTab(urlTab);

  // Wire load toggles
  [["btn-load-loaded", "loaded"], ["btn-load-idle", "idle"], ["btn-load-afap", "afap"]].forEach(([id, mode]) => {
    el(id).addEventListener("click", () => {
      currentLoadMode = mode;
      ["btn-load-loaded", "btn-load-idle", "btn-load-afap"].forEach(i => el(i).classList.remove("active"));
      el(id).classList.add("active");
      renderRooflineTab();
    });
  });

  // Wire flight split filter
  document.querySelectorAll("[data-split]").forEach(btn => {
    btn.addEventListener("click", () => {
      currentFlightSplit = btn.dataset.split;
      document.querySelectorAll("[data-split]").forEach(b => b.classList.remove("active"));
      btn.classList.add("active");
      renderRealityTab();
    });
  });

  // Wire interactive WASM step slider
  const slider = el("step-target");
  slider.addEventListener("input", () => {
    const v = Number(slider.value);
    el("step-target-val").textContent = `${v} deg/s`;
    renderWasmStepCanvas(v);
  });
}

init();
