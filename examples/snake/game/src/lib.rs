//! Snake game with a logical refresh clock and periodic food placement.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

pub mod game {
    mod support;
    use boomerang::prelude::*;
    use crossterm::event::KeyCode;
    use snake_keyboard::Key;
    use std::time::Duration;
    use support::*;

    #[derive(Default, Interface)]
    pub struct Ports {
        pub key: Input<Key>,
        pub ready: Input<()>,
    }
    #[derive(Default, Resources)]
    pub struct Events {
        screen_refresh: Logical<()>,
        manually_add_more_food: Logical<()>,
        add_more_food: Logical<()>,
    }

    #[derive(Reactor)]
    #[reactor(interface = Ports, resources = Events)]
    pub struct SnakeState {
        /// Body positions and current head.
        snake: CircularSnake,
        /// Board cells for rendering and collision checks.
        grid: SnakeGrid,
        /// Speed level that increases after each food item.
        tempo: u32,
        /// Time reduction for each speed level.
        tempo_step: Duration,
        /// Latest requested direction from the keyboard.
        pending_direction: Direction,
        /// Current movement direction after reverse-turn checks.
        snake_direction: Direction,
        /// Number of food items on the board.
        food_on_grid: u32,
        /// Maximum number of food items on the board.
        max_food_on_grid: u32,
    }

    impl Default for SnakeState {
        fn default() -> Self {
            let snake = CircularSnake::new(16);
            let grid = SnakeGrid::new(16, &snake);
            Self {
                snake,
                grid,
                tempo: 1,
                tempo_step: Duration::from_millis(40),
                pending_direction: Direction::Right,
                snake_direction: Direction::Right,
                food_on_grid: 0,
                max_food_on_grid: 2,
            }
        }
    }

    #[reactions]
    impl SnakeState {
        #[init]
        fn new(_: ()) -> Self {
            Self::default()
        }

        #[reaction(ready)]
        fn start(
            &self,
            #[schedule(screen_refresh)] mut refresh: Schedule<()>,
            #[schedule(add_more_food)] mut food: Schedule<()>,
        ) -> ReactionResult {
            output::paint_on_raw_console(&self.grid);
            refresh.after(1_000_000_000, ())?;
            food.now(())?;
            Ok(())
        }

        #[reaction(screen_refresh)]
        fn refresh(&self, #[schedule(screen_refresh)] mut next: Schedule<()>) -> ReactionResult {
            let delay = Duration::from_millis(400)
                - (self.tempo_step * self.tempo).min(Duration::from_millis(300));
            next.after(delay.as_nanos() as u64, ())?;
            Ok(())
        }

        #[reaction(screen_refresh)]
        fn advance(
            &mut self,
            #[schedule(manually_add_more_food)] mut food: Schedule<()>,
            stop: Stop,
        ) {
            if self.pending_direction != self.snake_direction.opposite() {
                self.snake_direction = self.pending_direction;
            }
            match self
                .snake
                .slither_forward(self.snake_direction, &mut self.grid)
            {
                UpdateResult::GameOver => {
                    stop.request().unwrap();
                    return;
                }
                UpdateResult::FoodEaten => {
                    self.food_on_grid -= 1;
                    if self.food_on_grid == 0 {
                        food.now(()).unwrap();
                    }
                    self.tempo += 1;
                }
                UpdateResult::NothingInParticular => {}
            }
            output::paint_on_raw_console(&self.grid);
        }

        #[reaction]
        fn keyboard(&mut self, #[trigger(key)] key: &Key) {
            self.pending_direction = match key.0.code {
                KeyCode::Left => Direction::Left,
                KeyCode::Right => Direction::Right,
                KeyCode::Up => Direction::Up,
                KeyCode::Down => Direction::Down,
                _ => return,
            };
        }

        #[reaction(add_more_food)]
        fn food_clock(&self, #[schedule(add_more_food)] mut next: Schedule<()>) -> ReactionResult {
            next.after(5_000_000_000, ())?;
            Ok(())
        }

        #[reaction(manually_add_more_food, add_more_food)]
        fn add_food(&mut self) {
            if self.food_on_grid >= self.max_food_on_grid {
                return;
            }
            if let Some(cell) = self.grid.find_random_free_cell() {
                self.grid[cell] = CellState::Food;
                self.food_on_grid += 1;
            }
        }

        #[reaction(shutdown)]
        fn shutdown(&self) {
            print!("Game over! Your score was: {}\r\n", self.snake.len());
        }
    }
}
