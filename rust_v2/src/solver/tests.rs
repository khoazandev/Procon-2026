use super::*;

mod problem_and_flank;
mod routing_and_search;
mod two_day_rollout;

fn road_corridor(steps: i32, tanker: Option<i32>, fuel: i32, limit: i32) -> Box<SolverProblem> {
    corridor_with_target(steps + 1, steps, steps, tanker, fuel, limit)
}

fn corridor_with_target(width: i32, target: i32, steps: i32, tanker: Option<i32>, fuel: i32, limit: i32) -> Box<SolverProblem> {
    let n = width as usize;
    let mut cell_spot = vec![-1; n];
    cell_spot[target as usize] = 0;
    let na = if tanker.is_some() { 2 } else { 1 };
    SolverProblem::from_slices(
        width, 1, steps, limit, 1, 1, na, 1, 1,
        &vec![3; n], &vec![0; n], &cell_spot, &[target], &[0], &[1],
        BitMask256::default(), &[0, 1][..na], &[0, tanker.unwrap_or(0)][..na],
        &[fuel, limit][..na], &[BitMask256::default(); 2][..na], &[], None, 10.0, 40.0, 1, 1,
    )
}
