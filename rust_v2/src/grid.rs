pub const INF_DIST: i32 = 1_000_000_000;
pub const MAX_CELLS: usize = 1024;
pub const MAX_AGENTS: usize = 8;
pub const MAX_SPOTS: usize = 256;
pub const MAX_CHAINS: usize = 256;
pub const MAX_ACT_PER_AGENT: usize = 1024;
pub const ACT_SAFE_CAP: usize = 1008;
pub const MAX_FRONT: usize = 24;

pub const EVEN_DX: [i32; 6] = [0, 1, 1, 1, 0, -1];
pub const EVEN_DY: [i32; 6] = [-1, -1, 0, 1, 1, 0];
pub const ODD_DX: [i32; 6] = [-1, 0, 1, 0, -1, -1];
pub const ODD_DY: [i32; 6] = [-1, -1, 0, 1, 1, 0];

#[derive(Clone)]
pub struct GridInfo {
    pub w: i32,
    pub h: i32,
    pub n: usize,
    pub neigh: [[i32; 6]; MAX_CELLS],
    pub step_cost: [u8; MAX_CELLS],
    pub fuel_cost: [u8; MAX_CELLS],
    pub is_pond: [u8; MAX_CELLS],
    pub is_road: [u8; MAX_CELLS],
}

impl GridInfo {
    pub fn new(w: i32, h: i32, terrain: &[i32], road_state: &[i32]) -> Self {
        let n = (w * h) as usize;
        let mut g = Self {
            w,
            h,
            n,
            neigh: [[-1; 6]; MAX_CELLS],
            step_cost: [0; MAX_CELLS],
            fuel_cost: [0; MAX_CELLS],
            is_pond: [0; MAX_CELLS],
            is_road: [0; MAX_CELLS],
        };
        for y in 0..h {
            let (dx, dy) = if (y & 1) != 0 {
                (&ODD_DX, &ODD_DY)
            } else {
                (&EVEN_DX, &EVEN_DY)
            };
            for x in 0..w {
                let id = (y * w + x) as usize;
                let t = terrain[id];
                let rs = road_state[id];
                g.is_pond[id] = if t == 2 { 1 } else { 0 };
                g.is_road[id] = if t == 3 { 1 } else { 0 };
                match t {
                    0 => {
                        g.step_cost[id] = 2;
                        g.fuel_cost[id] = 1;
                    }
                    1 => {
                        g.step_cost[id] = 3;
                        g.fuel_cost[id] = 2;
                    }
                    3 => {
                        g.fuel_cost[id] = 2;
                        g.step_cost[id] = match rs {
                            0 => 1,
                            1 => 2,
                            _ => 4,
                        };
                    }
                    _ => {
                        g.step_cost[id] = 0;
                        g.fuel_cost[id] = 0;
                    }
                }
                for d in 0..6 {
                    let nx = x + dx[d];
                    let ny = y + dy[d];
                    if nx >= 0 && nx < w && ny >= 0 && ny < h {
                        let nid = (ny * w + nx) as usize;
                        g.neigh[id][d] = if terrain[nid] == 2 { -1 } else { nid as i32 };
                    } else {
                        g.neigh[id][d] = -1;
                    }
                }
            }
        }
        g
    }
}

pub fn direction_between_cells(grid: &GridInfo, u: i32, v: i32) -> Option<i32> {
    if grid.w <= 0 || grid.h <= 0 || u < 0 || v < 0 {
        return None;
    }
    let n = grid.n as i32;
    if u >= n || v >= n {
        return None;
    }
    let ux = u % grid.w;
    let uy = u / grid.w;
    let vx = v % grid.w;
    let vy = v / grid.w;
    let (dx, dy) = if (uy & 1) != 0 {
        (&ODD_DX, &ODD_DY)
    } else {
        (&EVEN_DX, &EVEN_DY)
    };
    for d in 0..6 {
        if ux + dx[d] == vx && uy + dy[d] == vy {
            return Some(d as i32);
        }
    }
    None
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct BitMask256 {
    pub w: [u64; 4],
}

impl BitMask256 {
    #[inline(always)]
    pub fn clear(&mut self) {
        self.w = [0; 4];
    }
    #[inline(always)]
    pub fn set(&mut self, idx: i32) {
        if idx >= 0 && idx < 256 {
            let u = idx as usize;
            self.w[u >> 6] |= 1u64 << (u & 63);
        }
    }
    #[inline(always)]
    pub fn get(&self, idx: i32) -> bool {
        if idx < 0 || idx >= 256 {
            return false;
        }
        let u = idx as usize;
        ((self.w[u >> 6] >> (u & 63)) & 1u64) != 0
    }
    #[inline(always)]
    pub fn popcount(&self) -> i32 {
        (self.w[0].count_ones()
            + self.w[1].count_ones()
            + self.w[2].count_ones()
            + self.w[3].count_ones()) as i32
    }
    #[inline(always)]
    pub fn popcount_andnot(&self, ex: &BitMask256) -> i32 {
        ((self.w[0] & !ex.w[0]).count_ones()
            + (self.w[1] & !ex.w[1]).count_ones()
            + (self.w[2] & !ex.w[2]).count_ones()
            + (self.w[3] & !ex.w[3]).count_ones()) as i32
    }
    #[inline(always)]
    pub fn bitor_assign(&mut self, rhs: &BitMask256) {
        self.w[0] |= rhs.w[0];
        self.w[1] |= rhs.w[1];
        self.w[2] |= rhs.w[2];
        self.w[3] |= rhs.w[3];
    }
}

impl std::ops::BitOrAssign for BitMask256 {
    #[inline(always)]
    fn bitor_assign(&mut self, rhs: Self) {
        BitMask256::bitor_assign(self, &rhs);
    }
}

#[derive(Clone, Debug)]
pub struct SplitMix64 {
    x: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self {
            x: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }
    #[inline(always)]
    pub fn next_u64(&mut self) -> u64 {
        self.x = self.x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline(always)]
    pub fn rand_int(&mut self, n: usize) -> usize {
        (self.next_u64() % (n as u64)) as usize
    }
    #[inline(always)]
    pub fn rand_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
    }
}

#[derive(Clone, Copy)]
struct HeapItem {
    dist: u64,
    node: usize,
}

pub fn compute_sssp_mode(
    g: &GridInfo,
    src: usize,
    mode_kind: i32,
    road_pen: &[u64; MAX_CELLS],
    spot_bonus: &[u64; MAX_CELLS],
    out_steps: &mut [i32],
    out_fuel: &mut [i32],
    out_first_dir: &mut [i8],
) {
    let n = g.n;
    let mut dist_k = [u64::MAX; MAX_CELLS];
    for i in 0..n {
        out_steps[i] = INF_DIST;
        out_fuel[i] = INF_DIST;
        out_first_dir[i] = -1;
    }
    if g.is_pond[src] != 0 {
        return;
    }
    dist_k[src] = 0;
    out_steps[src] = 0;
    out_fuel[src] = 0;

    let mut heap = [HeapItem { dist: 0, node: 0 }; MAX_CELLS * 6];
    heap[0] = HeapItem { dist: 0, node: src };
    let mut hsz: usize = 1;

    while hsz > 0 {
        let top = heap[0];
        hsz -= 1;
        if hsz > 0 {
            let last = heap[hsz];
            let mut idx = 0usize;
            loop {
                let l = (idx << 1) + 1;
                if l >= hsz {
                    break;
                }
                let r = l + 1;
                let sm = if r < hsz && heap[r].dist < heap[l].dist { r } else { l };
                if last.dist <= heap[sm].dist {
                    break;
                }
                heap[idx] = heap[sm];
                idx = sm;
            }
            heap[idx] = last;
        }

        let u = top.node;
        if top.dist > dist_k[u] {
            continue;
        }
        let sc = g.step_cost[u] as u64;
        let fc = g.fuel_cost[u] as u64;
        let ns = out_steps[u] + sc as i32;
        let nf = out_fuel[u] + fc as i32;

        for d in 0..6 {
            let v_i = g.neigh[u][d];
            if v_i < 0 {
                continue;
            }
            let v = v_i as usize;
            let rd_v = g.is_road[v] as u64;
            let pen_v = road_pen[v];
            let sb_v = spot_bonus[v];

            let ew = match mode_kind {
                // 0: Pure Fast patrol (strict min-steps + tiny jam tie-breaker so tight days never lose reachability)
                0 => (sc * 10_000 + fc * 25 + rd_v * 8 + pen_v.min(3_200) / 4)
                    .saturating_sub(sb_v)
                    .max(1),
                // 1: Pure Min-Fuel patrol
                1 => (fc * 1_000_000 + sc * 10_000 + rd_v * 8 + pen_v.min(3_200) / 4)
                    .saturating_sub(sb_v)
                    .max(1),
                // 2: Tanker (0 fuel, prefers PLAIN 2s over CONGESTED ROAD 2s without sacrificing min-step reachability)
                2 => (sc * 10_000 + rd_v * 250 + pen_v.min(3_000)).max(1),
                // 3: Balanced / Jam-Avoiding patrol (uses SMOOTH ROAD, detours around about-to-jam roads)
                3 => (sc * 10_000 + fc * 3_500 + rd_v * 12 + pen_v)
                    .saturating_sub(sb_v)
                    .max(1),
                // 4: Off-road / Semi-Eco patrol (prefers PLAIN 2s/1f over SMOOTH ROAD 1s/2f)
                _ => (sc * 10_000 + fc * 11_500 + rd_v * 600 + pen_v * 2)
                    .saturating_sub(sb_v)
                    .max(1),
            };
            let nd = top.dist + ew;
            if nd < dist_k[v]
                || (nd == dist_k[v]
                    && (ns < out_steps[v] || (ns == out_steps[v] && nf < out_fuel[v])))
            {
                dist_k[v] = nd;
                out_steps[v] = ns;
                out_fuel[v] = nf;
                out_first_dir[v] = if u == src { d as i8 } else { out_first_dir[u] };
                let mut idx = hsz;
                hsz += 1;
                while idx > 0 {
                    let p = (idx - 1) >> 1;
                    if heap[p].dist <= nd {
                        break;
                    }
                    heap[idx] = heap[p];
                    idx = p;
                }
                heap[idx] = HeapItem { dist: nd, node: v };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_direction_between_cells_even_and_odd_rows() {
        let g = GridInfo::new(4, 4, &[0; 16], &[0; 16]);
        // Even row y=0, x=1 (cell 1): neighbors (1,-1 none), (2,-1 none), (2,0->2), (2,1->6), (1,1->5), (0,0->0)
        assert_eq!(direction_between_cells(&g, 1, 2), Some(2));
        assert_eq!(direction_between_cells(&g, 1, 6), Some(3));
        assert_eq!(direction_between_cells(&g, 1, 5), Some(4));
        assert_eq!(direction_between_cells(&g, 1, 0), Some(5));
        // Odd row y=1, x=1 (cell 5): neighbors (0,0->0), (1,0->1), (2,1->6), (1,2->9), (0,2->8), (0,1->4)
        assert_eq!(direction_between_cells(&g, 5, 0), Some(0));
        assert_eq!(direction_between_cells(&g, 5, 1), Some(1));
        assert_eq!(direction_between_cells(&g, 5, 6), Some(2));
        assert_eq!(direction_between_cells(&g, 5, 9), Some(3));
        assert_eq!(direction_between_cells(&g, 5, 8), Some(4));
        assert_eq!(direction_between_cells(&g, 5, 4), Some(5));
        assert_eq!(direction_between_cells(&g, 0, 15), None);
    }

    #[test]
    fn test_bitmask256_ops() {
        let mut m = BitMask256::default();
        m.set(0);
        m.set(63);
        m.set(64);
        m.set(255);
        assert_eq!(m.popcount(), 4);
        assert!(m.get(64));
        assert!(!m.get(65));
        let mut ex = BitMask256::default();
        ex.set(63);
        assert_eq!(m.popcount_andnot(&ex), 3);
    }
}
