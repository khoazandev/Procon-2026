/**
 * HexRenderer: High-Performance 3-Layer Stacked Canvas Engine for HEXUDON.
 * Eliminates render bottlenecks by caching static terrain and road networks.
 */

const SQRT3 = Math.sqrt(3);

const TERRAIN_CONFIG = {
  0: { name: "PLAIN", color: "#10b981", stroke: "#047857", cost: "2 steps, 1 fuel" },
  1: { name: "MOUNTAIN", color: "#b45309", stroke: "#78350f", cost: "3 steps, 2 fuel" },
  2: { name: "POND", color: "#0284c7", stroke: "#0369a1", cost: "Impassable" },
  3: { name: "ROAD", color: "#475569", stroke: "#334155", cost: "1..4 steps, 2 fuel" },
};

const ROAD_COLORS = {
  0: { color: "#64748b", glow: "rgba(100, 116, 139, 0.4)", label: "SMOOTH" },
  1: { color: "#f59e0b", glow: "rgba(245, 158, 11, 0.6)", label: "CONGESTED" },
  2: { color: "#ef4444", glow: "rgba(239, 68, 68, 0.9)", label: "JAM" },
};

const CHAIN_PALETTE = [
  "#ec4899", "#8b5cf6", "#f59e0b", "#14b8a6", "#ef4444", "#84cc16", "#06b6d4", "#f43f5e"
];

class HexRenderer {
  constructor(containerId) {
    this.container = document.getElementById(containerId);
    this.bgCanvas = document.getElementById("bgCanvas");
    this.trafficCanvas = document.getElementById("trafficCanvas");
    this.hudCanvas = document.getElementById("hudCanvas");

    this.bgCtx = this.bgCanvas.getContext("2d");
    this.trafficCtx = this.trafficCanvas.getContext("2d");
    this.hudCtx = this.hudCanvas.getContext("2d");

    this.width = 16;
    this.height = 16;
    this.radius = 22;
    this.board = null;
    this.roadStates = {};
    this.teamColors = {};
    this.pulses = []; // Temporary pulse animations
  }

  setTeams(teams) {
    this.teamColors = {};
    if (Array.isArray(teams)) {
      for (const t of teams) {
        if (t && t.team_id && t.color) {
          this.teamColors[t.team_id] = t.color;
        }
      }
    }
  }

  resize(mapWidth, mapHeight) {
    this.width = mapWidth;
    this.height = mapHeight;

    // Dynamically calculate radius to fit nicely inside container
    const availableWidth = this.container.clientWidth || 800;
    const availableHeight = this.container.clientHeight || 600;

    const totalHexW = (mapWidth + 0.5) * SQRT3;
    const totalHexH = (mapHeight * 1.5) + 0.5;

    const rW = (availableWidth - 80) / totalHexW;
    const rH = (availableHeight - 80) / totalHexH;
    this.radius = Math.max(12, Math.min(36, Math.min(rW, rH)));

    const canvasWidth = Math.ceil((mapWidth + 1) * SQRT3 * this.radius + 60);
    const canvasHeight = Math.ceil((mapHeight * 1.5 + 1) * this.radius + 60);

    for (const c of [this.bgCanvas, this.trafficCanvas, this.hudCanvas]) {
      c.width = canvasWidth;
      c.height = canvasHeight;
      c.style.width = `${canvasWidth}px`;
      c.style.height = `${canvasHeight}px`;
    }
  }

  cellIdToXY(cellId) {
    return {
      x: cellId % this.width,
      y: Math.floor(cellId / this.width),
    };
  }

  xyToCellId(x, y) {
    if (x < 0 || x >= this.width || y < 0 || y >= this.height) return null;
    return y * this.width + x;
  }

  xyToCube(x, y) {
    const q = x - Math.floor((y + (y & 1)) / 2);
    const r = y;
    const s = -q - r;
    return { q, r, s };
  }

  getHexCenter(x, y) {
    const isShifted = (y & 1) === 0;  // official layout: even rows shifted right
    const cx = 40 + (x * SQRT3 * this.radius) + (isShifted ? (SQRT3 * this.radius) / 2 : 0);
    const cy = 40 + (y * 1.5 * this.radius);
    return { cx, cy };
  }

  pixelToCell(px, py) {
    // Find closest hex center
    let closestCell = null;
    let minDist = Infinity;
    for (let cid = 0; cid < this.width * this.height; cid++) {
      const { x, y } = this.cellIdToXY(cid);
      const { cx, cy } = this.getHexCenter(x, y);
      const dist = Math.hypot(px - cx, py - cy);
      if (dist < this.radius && dist < minDist) {
        minDist = dist;
        closestCell = cid;
      }
    }
    return closestCell;
  }

  drawHexPath(ctx, cx, cy, r) {
    ctx.beginPath();
    for (let i = 0; i < 6; i++) {
      const angle_deg = 60 * i - 30;
      const angle_rad = (Math.PI / 180) * angle_deg;
      const px = cx + r * Math.cos(angle_rad);
      const py = cy + r * Math.sin(angle_rad);
      if (i === 0) ctx.moveTo(px, py);
      else ctx.lineTo(px, py);
    }
    ctx.closePath();
  }

  renderStatic(board) {
    this.board = board;
    const ctx = this.bgCtx;
    ctx.clearRect(0, 0, this.bgCanvas.width, this.bgCanvas.height);

    const terrainGrid = board.terrain_grid || [];
    const spots = board.spots || [];
    const spotMap = {};
    for (const s of spots) spotMap[s.cell_id] = s;

    // 1. Draw all hexes
    for (let cid = 0; cid < this.width * this.height; cid++) {
      const { x, y } = this.cellIdToXY(cid);
      const { cx, cy } = this.getHexCenter(x, y);
      const tType = terrainGrid[cid] ?? 0;
      const tConf = TERRAIN_CONFIG[tType] || TERRAIN_CONFIG[0];

      this.drawHexPath(ctx, cx, cy, this.radius);
      ctx.fillStyle = tConf.color;
      ctx.fill();
      ctx.lineWidth = 1;
      ctx.strokeStyle = tConf.stroke;
      ctx.stroke();

      // Mini coordinates for readability
      if (this.radius >= 20) {
        ctx.fillStyle = "rgba(255, 255, 255, 0.25)";
        ctx.font = `${Math.floor(this.radius * 0.35)}px sans-serif`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(`${x},${y}`, cx, cy + this.radius * 0.45);
      }
    }

    // 2. Draw Udon Spots
    for (const s of spots) {
      const { x, y } = this.cellIdToXY(s.cell_id);
      const { cx, cy } = this.getHexCenter(x, y);
      const chainColor = CHAIN_PALETTE[s.chain_id % CHAIN_PALETTE.length];

      // Outer chain indicator circle
      ctx.beginPath();
      ctx.arc(cx, cy, this.radius * 0.65, 0, Math.PI * 2);
      ctx.fillStyle = "rgba(15, 23, 42, 0.85)";
      ctx.fill();
      ctx.lineWidth = 2.5;
      ctx.strokeStyle = chainColor;
      ctx.stroke();

      // Udon Bowl icon
      ctx.fillStyle = "#ffffff";
      ctx.font = `${Math.floor(this.radius * 0.65)}px sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText("🍜", cx, cy - 1);
    }
  }

  renderTraffic(roadStates) {
    this.roadStates = roadStates || {};
    const ctx = this.trafficCtx;
    ctx.clearRect(0, 0, this.trafficCanvas.width, this.trafficCanvas.height);

    if (!this.board) return;
    const terrainGrid = this.board.terrain_grid || [];

    for (let cid = 0; cid < this.width * this.height; cid++) {
      if (terrainGrid[cid] !== 3) continue; // Only ROAD cells

      const { x, y } = this.cellIdToXY(cid);
      const { cx, cy } = this.getHexCenter(x, y);
      const state = this.roadStates[cid] ?? 0;
      const rInfo = ROAD_COLORS[state] || ROAD_COLORS[0];

      this.drawHexPath(ctx, cx, cy, this.radius - 2);
      ctx.fillStyle = rInfo.glow;
      ctx.fill();
      ctx.lineWidth = state === 2 ? 3 : 2;
      ctx.strokeStyle = rInfo.color;
      ctx.stroke();

      if (state === 2 && this.radius >= 18) {
        ctx.fillStyle = "#ffffff";
        ctx.font = `bold ${Math.floor(this.radius * 0.38)}px sans-serif`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText("JAM", cx, cy);
      }
    }
  }

  renderDynamic(currentTick, nextTick, alpha = 0.0, selectedCell = null, hoverCell = null) {
    const ctx = this.hudCtx;
    ctx.clearRect(0, 0, this.hudCanvas.width, this.hudCanvas.height);

    // 1. Draw Hover / Selected Highlights
    if (hoverCell !== null) {
      const { x, y } = this.cellIdToXY(hoverCell);
      const { cx, cy } = this.getHexCenter(x, y);
      this.drawHexPath(ctx, cx, cy, this.radius + 1);
      ctx.lineWidth = 2;
      ctx.strokeStyle = "rgba(255, 255, 255, 0.7)";
      ctx.stroke();
    }
    if (selectedCell !== null) {
      const { x, y } = this.cellIdToXY(selectedCell);
      const { cx, cy } = this.getHexCenter(x, y);
      this.drawHexPath(ctx, cx, cy, this.radius + 2);
      ctx.lineWidth = 3;
      ctx.strokeStyle = "#38bdf8";
      ctx.stroke();
    }

    if (!currentTick || !currentTick.teams) return;

    // 2. Render vehicles with Lerp Interpolation and distinct Team Colors
    const teamEntries = Object.entries(currentTick.teams);
    for (let tIdx = 0; tIdx < teamEntries.length; tIdx++) {
      const [teamId, tData] = teamEntries[tIdx];
      const teamColor = this.teamColors[teamId] || CHAIN_PALETTE[tIdx % CHAIN_PALETTE.length];
      const agentsNow = tData.agents || [];
      const agentsNext = (nextTick && nextTick.teams && nextTick.teams[teamId]) ? nextTick.teams[teamId].agents : agentsNow;

      for (let i = 0; i < agentsNow.length; i++) {
        const aNow = agentsNow[i];
        const aNext = (i < agentsNext.length) ? agentsNext[i] : aNow;

        const posStart = this.getHexCenter(this.cellIdToXY(aNow.cell_id).x, this.cellIdToXY(aNow.cell_id).y);
        const posEnd = this.getHexCenter(this.cellIdToXY(aNext.cell_id).x, this.cellIdToXY(aNext.cell_id).y);

        // Smooth Lerp Coordinates
        const curX = (1 - alpha) * posStart.cx + alpha * posEnd.cx;
        const curY = (1 - alpha) * posStart.cy + alpha * posEnd.cy;

        // Vehicle Body with Team Color Ring
        const isRefuel = aNow.type === "REFUEL";
        const vRadius = this.radius * 0.45;

        ctx.beginPath();
        ctx.arc(curX, curY, vRadius, 0, Math.PI * 2);
        ctx.fillStyle = isRefuel ? "#f59e0b" : teamColor;
        ctx.fill();
        ctx.lineWidth = 2.5;
        ctx.strokeStyle = isRefuel ? teamColor : "#ffffff";
        ctx.stroke();

        // Icon inside vehicle
        ctx.fillStyle = "#ffffff";
        ctx.font = `${Math.floor(vRadius * 1.1)}px sans-serif`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(isRefuel ? "⛽" : "🚗", curX, curY);

        // Fuel Bar on top
        if (!isRefuel) {
          const maxFuel = aNow.max_fuel || 12;
          const fuelRatio = Math.max(0, Math.min(1, aNow.fuel / maxFuel));
          const barW = this.radius * 0.9;
          const barH = 4;
          const barX = curX - barW / 2;
          const barY = curY - vRadius - 6;

          ctx.fillStyle = "rgba(0, 0, 0, 0.7)";
          ctx.fillRect(barX - 1, barY - 1, barW + 2, barH + 2);

          ctx.fillStyle = fuelRatio > 0.4 ? "#10b981" : fuelRatio > 0.2 ? "#f59e0b" : "#ef4444";
          ctx.fillRect(barX, barY, barW * fuelRatio, barH);
        }
      }
    }
  }
}

window.HexRenderer = HexRenderer;
