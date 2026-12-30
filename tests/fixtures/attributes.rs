//! /attribute, and what equipment, effects and the game mode do to attributes.
use super::{
    commands::{all, until, wait_for},
    *,
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn attributes_change_players_and_survive_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            (
                "attribute One max_health get",
                "The value of attribute Max Health for entity One is 20.0",
            ),
            (
                "attribute One movement_speed base get",
                "The base value of attribute Speed for entity One is 0.10000000149011612",
            ),
            (
                "attribute One max_health base set 40",
                "The base value for attribute Max Health for entity One set to 40.0",
            ),
        ],
    )
    .await;
    // One attribute, number 23, with the base 40 and no modifiers.
    let mut packet = vec![1, 23];
    packet.extend_from_slice(&40.0_f64.to_be_bytes());
    packet.push(0);
    wait_for(&mut one, 134, &packet).await;
    all(
        &mut server,
        &[
            ("effect give One instant_health 1 5", "Applied"),
            ("data get entity One Health", "40"),
            (
                "attribute One minecraft:max_health modifier add test:more 0.5 add_multiplied_total",
                "Added modifier test:more to attribute Max Health for entity One",
            ),
            (
                "attribute One max_health modifier add test:more 1 add_value",
                "Modifier test:more is already present on attribute Max Health for entity One",
            ),
            (
                "attribute One max_health modifier value get test:more",
                "The value of modifier test:more on attribute Max Health for entity One is 0.5",
            ),
            ("attribute One max_health get 2", "for entity One is 60.0"),
            (
                "attribute One follow_range get",
                "Entity One has no attribute Mob Follow Range",
            ),
            (
                "attribute One max_health modifier remove test:none",
                "Attribute Max Health for entity One has no modifier test:none",
            ),
            ("attribute One nothing get", "Can't find element"),
            // The result goes to a score, multiplied by the scale.
            ("scoreboard objectives add n dummy", "Created new objective"),
            (
                "execute store result score One n run attribute One max_health get 10",
                "is 60.0",
            ),
            ("scoreboard players get One n", "One has 600"),
            // Items count in their slot only.
            (
                "item replace entity One weapon.mainhand with stick[attribute_modifiers=[{type:\"max_health\",id:\"test:stick\",amount:-10,operation:\"add_value\",slot:\"mainhand\"}]]",
                "Replaced a slot",
            ),
            ("attribute One max_health get", "for entity One is 45.0"),
            (
                "item replace entity One weapon.offhand from entity One weapon.mainhand",
                "Replaced a slot",
            ),
            ("attribute One max_health get", "for entity One is 45.0"),
            ("item replace entity One weapon.mainhand with diamond_sword", "Replaced a slot"),
            ("attribute One max_health get", "for entity One is 60.0"),
            ("attribute One attack_damage get", "for entity One is 7.0"),
            ("effect give One strength 100 1", "Applied"),
            ("attribute One attack_damage get", "for entity One is 13.0"),
            (
                "item replace entity One armor.chest with diamond_chestplate",
                "Replaced a slot",
            ),
            ("attribute One armor get", "for entity One is 8.0"),
            ("gamemode creative One", "Creative Mode"),
        ],
    )
    .await;
    until(
        &mut server,
        "attribute One entity_interaction_range get",
        "for entity One is 5.0",
    )
    .await;
    all(
        &mut server,
        &[
            ("gamemode survival One", "Survival Mode"),
            ("effect give One instant_health 1 5", "Applied"),
            ("data get entity One Health", "60"),
        ],
    )
    .await;
    drop(one);
    server.player_left("One").await;
    server.stop().await;

    let mut server = Server::start_in_mode(directory.path(), "survival");
    let one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            // More health than usual is not lost on the way.
            ("data get entity One Health", "60"),
            ("attribute One max_health get", "for entity One is 60.0"),
            (
                "attribute One max_health modifier remove test:more",
                "Removed modifier test:more from attribute Max Health for entity One",
            ),
            ("data get entity One Health", "40"),
            (
                "attribute One max_health base reset",
                "The base value for attribute Max Health for entity One reset to default 20.0",
            ),
            ("data get entity One Health", "20"),
            // A long fall that this player does not feel.
            (
                "attribute One fall_damage_multiplier base set 0",
                "set to 0.0",
            ),
        ],
    )
    .await;
    drop(one);
    server.stop().await;
}
