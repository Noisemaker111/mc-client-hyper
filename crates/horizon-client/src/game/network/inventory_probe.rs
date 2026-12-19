// game-module-visibility: pub
// game-module-cfg: feature = "inventory-probe"
//! Feed translated inventory packets into a fresh replay session. The caller
//! provides the protocol connection and sends the resulting hotbar stack back.
use super::{
    Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources, mods,
};
use horizon_protocol::{item::Stack, packets::play};
use std::{path::Path, time::Instant};

pub fn run(
    base: &Path,
    work: &Path,
    exercise: impl FnOnce(&Path, &mut dyn FnMut(i32, play::ContainerSetSlot, &str) -> Stack),
) -> horizon_client::Result<()> {
    let launch = horizon_mod_package::selection::LaunchArguments::parse(
        std::iter::empty(),
        work,
        &work.join("home"),
        None,
    )?;
    let mut options = Options::from_launch(launch)?.ok_or("Missing launch options")?;
    options.game_dir = Some(work.to_owned());
    let resources = mods::content_root(base, &options.mods)?;
    let root = resources.prepared().to_owned();
    assert_ne!(root, base, "expected generated resources");
    let settings = Settings::default();
    // Use the headless resource loader, then switch to the same logical
    // client role as a game replay before applying packets.
    let loaded = load_resources(
        resources,
        Vec::new(),
        None,
        base,
        &settings,
        Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )?;
    options.resources = loaded.root.clone();
    options.execution_role = ExecutionRole::IntegratedServer;
    let audio = horizon_client::audio::Audio::silent(&loaded.pack.source);
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.ok_or("Missing GUI bundle")?,
        options,
        settings,
        audio,
        None,
    )?;
    game.reset_entity_residency();
    game.options.execution_role = ExecutionRole::Client;
    let mut connection = None;
    exercise(&root, &mut |generation, update, key| {
        if connection != Some(generation) {
            game.init_remote_for_replay().unwrap();
            connection = Some(generation);
            assert!(game.inventory[0].is_none());
        }
        assert_ne!(game.inventory[0].as_ref().map(|s| &*s.item), Some(key));
        game.handle_packet(play::Clientbound::ContainerSetSlot(update))
            .unwrap();
        let item = game.inventory[0]
            .as_ref()
            .expect("hotbar slot stayed empty");
        assert_eq!((&*item.item, item.count), (key, 3));
        assert_eq!(game.hotbar_pop[0], 5);
        assert!(game.inventory[1..].iter().all(Option::is_none));
        println!(
            "connection {generation} hotbar[0] = {} x{}",
            item.item, item.count
        );
        game.to_network(&game.inventory[0])
            .expect("hotbar stack did not encode")
    });
    Ok(())
}
