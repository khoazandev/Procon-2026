/**
 * Grandmaster Arena Studio: Timeline Playback, Tactics HUD, and Replay Controller.
 */

let renderer = null;
let currentReplay = null;
let flattenedTimeline = []; // [{ day, step, tick, roadStates }]
let currentTickIdx = 0;
let isPlaying = false;
let playbackSpeed = 1.0;
let lastFrameTime = 0;
let tickProgress = 0.0; // Lerp progress between current and next tick (0.0 .. 1.0)
let hoverCellId = null;
let selectedCellId = null;

// Bot pool definition matching server
const AVAILABLE_BOTS = {
  "apex_alpha_blitz": "⚡ APEX Plan Alpha (Tấn Công Tiếp Tế Lướt)",
  "apex_bravo_sabotage": "💣 APEX Plan Bravo (Gài Bẫy Kẹt Xe Đối Thủ)",
  "apex_charlie_range": "🛡️ APEX Plan Charlie (Phòng Thủ Siêu Tầm Xa)",
  "apex_omega_mcts": "🧠 APEX Plan Omega (Tư Duy Sâu AlphaZero MCTS)",
  "greedy_collector": "⚡ Đối Thủ Tham Lam Udon (Greedy Bot)",
  "saboteur": "💣 Đối Thủ Gài Bẫy Tắc Đường (Saboteur Bot)",
  "astar_heuristic": "📐 Đối Thủ Heuristic A* (AStar Bot)",
  "random_walk": "🎲 Đối Thủ Nhiễu Loạn (Random Walk Bot)",
  "neural_guided": "🔬 AI Deep ResNet Heuristic (PyTorch)",
  "greedy_baseline": "⚡ Đối Thủ Tham Lam Cơ Bản",
};

let teamsList = [
  { name: "Team 1 (👑 APEX Alpha Blitz)", bot_key: "apex_alpha_blitz" },
  { name: "Team 2 (💣 Saboteur Trap)", bot_key: "saboteur" },
  { name: "Team 3 (📐 AStar Heuristic)", bot_key: "astar_heuristic" },
  { name: "Team 4 (⚡ Greedy Collector)", bot_key: "greedy_collector" },
];

let agentRoles = ["REFUEL", "PATROL", "PATROL", "PATROL"];

// Initialize on DOM load
document.addEventListener("DOMContentLoaded", () => {
  renderer = new HexRenderer("viewport");

  renderAgentRolesUI();
  renderTeamsUI();
  setupEventListeners();

  // Generate initial preview map
  requestGenerateMap();

  // Start 60 FPS requestAnimationFrame render loop
  requestAnimationFrame(animationLoop);
});

function showToast(message, type = "info") {
  const container = document.getElementById("toastContainer");
  const toast = document.createElement("div");
  toast.className = `toast ${type}`;
  toast.textContent = message;
  container.appendChild(toast);
  setTimeout(() => {
    toast.remove();
  }, 3500);
}

function onFleetSizeChange() {
  const count = parseInt(document.getElementById("selectAgents").value);
  while (agentRoles.length < count) {
    agentRoles.push("PATROL");
  }
  agentRoles = agentRoles.slice(0, count);
  renderAgentRolesUI();
}

function renderAgentRolesUI() {
  const container = document.getElementById("agentRolesContainer");
  container.innerHTML = agentRoles.map((role, idx) => `
    <div class="agent-role-card">
      <div><strong>Xe #${idx + 1}</strong></div>
      <select onchange="updateAgentRole(${idx}, this.value)">
        <option value="PATROL" ${role === 'PATROL' ? 'selected' : ''}>🚗 Tuần Tra</option>
        <option value="REFUEL" ${role === 'REFUEL' ? 'selected' : ''}>⛽ Tiếp Tế</option>
      </select>
    </div>
  `).join("");
}

function updateAgentRole(idx, val) {
  agentRoles[idx] = val;
}

function renderTeamsUI() {
  const container = document.getElementById("teamsContainer");
  container.innerHTML = teamsList.map((team, idx) => `
    <div class="team-row">
      <input type="text" value="${team.name}" onchange="updateTeamName(${idx}, this.value)">
      <select onchange="updateTeamBot(${idx}, this.value)">
        ${Object.entries(AVAILABLE_BOTS).map(([k, label]) => `
          <option value="${k}" ${team.bot_key === k ? 'selected' : ''}>${label}</option>
        `).join("")}
      </select>
      ${teamsList.length > 2 ? `<button class="btn-remove-team" onclick="removeTeam(${idx})">✕</button>` : ''}
    </div>
  `).join("");
}

function updateTeamName(idx, val) { teamsList[idx].name = val; }
function updateTeamBot(idx, val) { teamsList[idx].bot_key = val; }
function removeTeam(idx) {
  if (teamsList.length > 2) {
    teamsList.splice(idx, 1);
    renderTeamsUI();
  }
}
function addTeam() {
  if (teamsList.length < 8) {
    teamsList.push({
      name: `Team ${teamsList.length + 1}`,
      bot_key: "random_walk",
    });
    renderTeamsUI();
  }
}

async function requestGenerateMap() {
  const size = parseInt(document.getElementById("selectSize").value);
  try {
    const res = await fetch("/api/generate_map", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        width: size,
        height: size,
        num_agents: agentRoles.length,
        num_chains: 4,
        num_spots: 8,
        seed: 42,
      }),
    });
    const mapData = await res.json();
    renderer.resize(mapData.width, mapData.height);
    renderer.renderStatic(mapData);
    renderer.renderTraffic(mapData.road_states);
    renderer.renderDynamic(null, null, 0.0);
    document.getElementById("mapStatusText").textContent = `🗺️ Bản đồ: ${mapData.width}x${mapData.height} (Sẵn sàng)`;
  } catch (err) {
    console.error("Map generation error:", err);
  }
}

async function startTournament() {
  const size = parseInt(document.getElementById("selectSize").value);
  const days = parseInt(document.getElementById("selectDays").value);
  const steps = parseInt(document.getElementById("inputSteps").value);
  const startBtn = document.getElementById("btnStartTournament");

  startBtn.textContent = "⏳ ĐANG MÔ PHỎNG GIẢI ĐẤU...";
  startBtn.disabled = true;

  try {
    const res = await fetch("/api/match/create", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        width: size,
        height: size,
        num_agents: agentRoles.length,
        num_chains: 4,
        num_spots: 8,
        num_days: days,
        steps_per_day: steps,
        seed: Math.floor(Math.random() * 100000),
        agent_types: agentRoles,
        teams: teamsList,
      }),
    });

    const data = await res.json();
    if (!res.ok) throw new Error(data.detail || "Failed to create match");

    loadReplay(data.replay);
    showToast("🎉 Giải đấu mô phỏng thành công! Đang phát Replay.", "success");
  } catch (err) {
    showToast(`Lỗi: ${err.message}`, "error");
    console.error(err);
  } finally {
    startBtn.textContent = "🚀 BẮT ĐẦU GIẢI ĐẤU (START ARENA)";
    startBtn.disabled = false;
  }
}

function loadReplay(replayData) {
  if (!replayData || replayData.schema_version !== "1.0.0") {
    showToast("File replay không hợp lệ hoặc thiếu schema_version 1.0.0!", "error");
    return;
  }

  currentReplay = replayData;
  const meta = replayData.meta;
  renderer.resize(meta.width, meta.height);
  renderer.renderStatic(replayData.board);

  // Flatten timeline ticks
  flattenedTimeline = [];
  for (const d of replayData.days) {
    let roadStates = d.road_states_start || {};
    for (const tick of d.ticks) {
      flattenedTimeline.push({
        day: d.day,
        step: tick.step,
        tickData: tick,
        roadStates: roadStates,
      });
    }
  }

  // Setup slider
  const slider = document.getElementById("timelineSlider");
  slider.min = 0;
  slider.max = Math.max(0, flattenedTimeline.length - 1);
  slider.value = 0;

  currentTickIdx = 0;
  tickProgress = 0.0;
  isPlaying = true;
  document.getElementById("btnPlayPause").textContent = "⏸ Tạm dừng";

  updatePlaybackState();
  renderLeaderboard(replayData.final_ranking);
}

function updatePlaybackState() {
  if (!flattenedTimeline.length) return;

  const current = flattenedTimeline[currentTickIdx];
  document.getElementById("timelineSlider").value = currentTickIdx;
  document.getElementById("timelineLabel").textContent = `Ngày ${current.day} / Bước ${current.step + 1}`;
  document.getElementById("mapStatusText").textContent = `🗺️ Đang phát: Ngày ${current.day}, Bước ${current.step + 1} (${currentTickIdx + 1}/${flattenedTimeline.length})`;

  // Render traffic for current day
  renderer.renderTraffic(current.roadStates);
}

function animationLoop(timestamp) {
  if (!lastFrameTime) lastFrameTime = timestamp;
  const delta = (timestamp - lastFrameTime) / 1000;
  lastFrameTime = timestamp;

  if (isPlaying && flattenedTimeline.length > 1) {
    // 1 step takes 0.4s at 1x speed
    const stepDuration = 0.4 / playbackSpeed;
    tickProgress += delta / stepDuration;

    if (tickProgress >= 1.0) {
      const advanceTicks = Math.floor(tickProgress);
      tickProgress -= advanceTicks;
      currentTickIdx += advanceTicks;

      if (currentTickIdx >= flattenedTimeline.length - 1) {
        currentTickIdx = flattenedTimeline.length - 1;
        isPlaying = false;
        tickProgress = 0.0;
        document.getElementById("btnPlayPause").textContent = "▶ Phát";
      }
      updatePlaybackState();
    }
  }

  // Render dynamic HUD and lerp vehicles
  if (flattenedTimeline.length > 0) {
    const cur = flattenedTimeline[currentTickIdx];
    const nxt = (currentTickIdx < flattenedTimeline.length - 1) ? flattenedTimeline[currentTickIdx + 1] : cur;
    renderer.renderDynamic(cur.tickData, nxt.tickData, tickProgress, selectedCellId, hoverCellId);
  }

  requestAnimationFrame(animationLoop);
}

function renderLeaderboard(rankings) {
  const container = document.getElementById("leaderboardContainer");
  if (!rankings || !rankings.length) return;

  const medals = ["🥇", "🥈", "🥉", "4️⃣", "5️⃣", "6️⃣", "7️⃣", "8️⃣"];

  container.innerHTML = `
    <table class="leaderboard-table">
      <thead>
        <tr>
          <th>Hạng</th>
          <th>Đội thi</th>
          <th>Chuỗi</th>
          <th>Tô Mì</th>
          <th>Thời Gian</th>
        </tr>
      </thead>
      <tbody>
        ${rankings.map((r, i) => `
          <tr>
            <td><span class="rank-badge">${medals[i] || r.rank}</span></td>
            <td><strong>${r.team_id}</strong></td>
            <td style="color:#38bdf8; font-weight:700;">${r.total_unique_chains}</td>
            <td style="color:#f59e0b;">${r.total_udons}</td>
            <td style="color:#94a3b8; font-size:11px;">${r.total_response_time_ms ? r.total_response_time_ms.toFixed(1) + 'ms' : '0ms'}</td>
          </tr>
        `).join("")}
      </tbody>
    </table>
  `;
}

function setupEventListeners() {
  document.getElementById("btnAddTeam").addEventListener("click", addTeam);
  document.getElementById("btnStartTournament").addEventListener("click", startTournament);
  document.getElementById("selectSize").addEventListener("change", requestGenerateMap);

  // Playback Buttons
  const btnPlayPause = document.getElementById("btnPlayPause");
  btnPlayPause.addEventListener("click", () => {
    if (!flattenedTimeline.length) return;
    isPlaying = !isPlaying;
    btnPlayPause.textContent = isPlaying ? "⏸ Tạm dừng" : "▶ Phát";
  });

  document.getElementById("btnFirst").addEventListener("click", () => {
    currentTickIdx = 0;
    tickProgress = 0.0;
    updatePlaybackState();
  });

  document.getElementById("btnLast").addEventListener("click", () => {
    if (!flattenedTimeline.length) return;
    currentTickIdx = flattenedTimeline.length - 1;
    tickProgress = 0.0;
    updatePlaybackState();
  });

  document.getElementById("btnPrev").addEventListener("click", () => {
    if (currentTickIdx > 0) {
      currentTickIdx--;
      tickProgress = 0.0;
      updatePlaybackState();
    }
  });

  document.getElementById("btnNext").addEventListener("click", () => {
    if (currentTickIdx < flattenedTimeline.length - 1) {
      currentTickIdx++;
      tickProgress = 0.0;
      updatePlaybackState();
    }
  });

  // Timeline Slider
  const slider = document.getElementById("timelineSlider");
  slider.addEventListener("input", (e) => {
    currentTickIdx = parseInt(e.target.value);
    tickProgress = 0.0;
    updatePlaybackState();
  });

  // Speed Selector
  document.getElementById("selectSpeed").addEventListener("change", (e) => {
    playbackSpeed = parseFloat(e.target.value);
  });

  // Replay Export
  document.getElementById("btnExportReplay").addEventListener("click", () => {
    if (!currentReplay) {
      showToast("Chưa có dữ liệu trận đấu để xuất!", "error");
      return;
    }
    const blob = new Blob([JSON.stringify(currentReplay, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `hexudon_replay_${currentReplay.match_id}.json`;
    a.click();
    URL.revokeObjectURL(url);
    showToast("💾 Đã xuất file Replay JSON thành công!", "success");
  });

  // Replay Import via File Input
  const fileInput = document.getElementById("inputReplayFile");
  fileInput.addEventListener("change", (e) => {
    const file = e.target.files[0];
    if (file) handleReplayFile(file);
  });

  // Drag and Drop Replay File
  window.addEventListener("dragover", (e) => e.preventDefault());
  window.addEventListener("drop", (e) => {
    e.preventDefault();
    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      handleReplayFile(e.dataTransfer.files[0]);
    }
  });

  // Tooltip & Mouse Inspection
  const hudCanvas = document.getElementById("hudCanvas");
  const tooltip = document.getElementById("inspectorTooltip");

  hudCanvas.addEventListener("mousemove", (e) => {
    if (!renderer) return;
    const rect = hudCanvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;
    const cellId = renderer.pixelToCell(px, py);

    hoverCellId = cellId;

    if (cellId !== null) {
      const { x, y } = renderer.cellIdToXY(cellId);
      const { q, r, s } = renderer.xyToCube(x, y);
      const tType = renderer.board ? renderer.board.terrain_grid[cellId] : 0;
      const tConf = TERRAIN_CONFIG[tType] || TERRAIN_CONFIG[0];
      const rState = renderer.roadStates[cellId];
      const rLabel = rState !== undefined ? ` [Đường: ${ROAD_COLORS[rState]?.label || 'SMOOTH'}]` : "";

      tooltip.style.display = "block";
      tooltip.style.left = `${e.clientX + 14}px`;
      tooltip.style.top = `${e.clientY + 14}px`;
      tooltip.innerHTML = `
        <strong>Ô #${cellId}</strong> (${x}, ${y}) | Cube (${q}, ${r}, ${s})<br>
        Địa hình: <span style="color:${tConf.color}">${tConf.name}</span>${rLabel}<br>
        Chi phí rời ô: ${tConf.cost}
      `;
    } else {
      tooltip.style.display = "none";
    }
  });

  hudCanvas.addEventListener("mouseleave", () => {
    hoverCellId = null;
    tooltip.style.display = "none";
  });

  hudCanvas.addEventListener("click", (e) => {
    if (!renderer) return;
    const rect = hudCanvas.getBoundingClientRect();
    selectedCellId = renderer.pixelToCell(e.clientX - rect.left, e.clientY - rect.top);
  });

  // Keyboard Shortcuts
  window.addEventListener("keydown", (e) => {
    if (e.target.tagName === "INPUT" || e.target.tagName === "SELECT") return;
    if (e.code === "Space") {
      e.preventDefault();
      btnPlayPause.click();
    } else if (e.code === "ArrowLeft") {
      document.getElementById("btnPrev").click();
    } else if (e.code === "ArrowRight") {
      document.getElementById("btnNext").click();
    } else if (e.code === "Home") {
      document.getElementById("btnFirst").click();
    } else if (e.code === "End") {
      document.getElementById("btnLast").click();
    }
  });
}

function handleReplayFile(file) {
  if (file.size > 50 * 1024 * 1024) {
    showToast("File replay quá lớn (> 50MB)!", "error");
    return;
  }

  const reader = new FileReader();
  reader.onload = async (event) => {
    try {
      const data = JSON.parse(event.target.result);
      if (!data.schema_version) {
        throw new Error("File thiếu trường bắt buộc: 'schema_version'!");
      }
      // Send to server to register and validate
      const res = await fetch("/api/replay/import", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(data),
      });
      const resData = await res.json();
      if (!res.ok) throw new Error(resData.detail || "Server rejected replay");

      loadReplay(resData.replay);
      showToast(`📂 Đã nạp thành công Replay: ${resData.match_id}`, "success");
    } catch (err) {
      showToast(`Lỗi nạp file Replay: ${err.message}`, "error");
    }
  };
  reader.readAsText(file);
}
