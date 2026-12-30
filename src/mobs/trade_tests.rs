use super::interaction_tests::{Fixture, USER};
use super::*;
use zerqon_inventory::Hand;
use zerqon_protocol::codec::put_varint;

fn number(value: i32) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(value, &mut out);
    out
}

/// A shift click on one slot of the open window.
fn quick(menu: i32, state: i32, slot: i16) -> Vec<u8> {
    let mut out = number(menu);
    out.extend(number(state));
    out.extend(slot.to_be_bytes());
    out.push(0);
    out.extend(number(1));
    // Nothing is told about changed slots, the cursor is empty.
    out.extend(number(0));
    out.push(0);
    out
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn villagers_learn_a_trade_and_sell_until_nothing_is_left() {
    let mut fixture = Fixture::new("survival").await;
    let state = Arc::clone(&fixture.state);
    let world = Arc::clone(state.world.as_ref().unwrap());
    let blocks = state.blocks.as_ref().unwrap();
    let composter = blocks
        .resolve("minecraft:composter", &BTreeMap::new())
        .unwrap();
    world
        .edit_blocks(vec![([3, 64, 1], composter.0)])
        .await
        .unwrap();
    let id = fixture
        .mobs()
        .summon(MobKind::Villager, [2.5, 64., 0.5])
        .await
        .unwrap();
    let items = Arc::clone(state.items.as_ref().unwrap());

    // Without work there is nothing to buy.
    let reply = fixture.interact(id, Hand::Main).await.unwrap();
    assert_eq!(reply, Reply::Trade(id));
    state
        .open_trade(USER, fixture.player.id(), id)
        .await
        .unwrap();
    assert!(fixture.inventory.open_market().unwrap().is_none());

    fixture.mobs().mind_shops(&items, 10).unwrap();
    let trade = fixture.trade(id);
    assert_eq!(
        (trade.craft, trade.level, trade.site),
        (5, 1, Some([3, 64, 1]))
    );
    assert_eq!(trade.offers.len(), 2);

    state
        .open_trade(USER, fixture.player.id(), id)
        .await
        .unwrap();
    let market = fixture.inventory.open_market().unwrap().unwrap();
    assert_eq!(market.deals.len(), 2);
    let packets = fixture.packets();
    assert!(
        packets.iter().any(|packet| packet[0] == 53),
        "no goods were sent"
    );

    // Buys with the first line as long as there is stock.
    let deal = market.deals[0].clone();
    let wanted = items.item(deal.wants.item()).unwrap().key.clone();
    let name = wanted.trim_start_matches("minecraft:");
    let price = u32::from(deal.price(&items).unwrap());
    fixture.give(name, price * 2, Hand::Main).await;
    fixture.packet(52, number(0)).await.unwrap();
    let (menu, revision) = fixture.inventory.window().unwrap();
    fixture.packet(18, quick(menu, revision, 2)).await.unwrap();
    let sold = fixture.inventory.open_market().unwrap().unwrap().deals[0].uses;
    assert_eq!(sold, 2);
    let paid = fixture.inventory.count_of(&deal.wants).unwrap();
    let got = fixture.inventory.count_of(&deal.gives).unwrap();
    assert_eq!((paid, got), (0, 2 * u32::from(deal.gives.count())));

    let business = fixture.mobs().mind_shops(&items, 11).unwrap();
    let trade = fixture.trade(id);
    assert_eq!(trade.offers[0].uses, 2);
    assert_eq!(trade.xp, 2 * u32::from(deal.xp));
    assert!((6..=12 + 5).contains(&business.orbs.iter().map(|(_, points)| points).sum::<u32>()));
    assert_eq!(trade.reputation(USER), 4);
    // Somebody else has to wait.
    let other = Uuid::from_u128(7);
    assert!(
        fixture
            .mobs()
            .open_shop(other, 9, id, &items, 12)
            .unwrap()
            .is_none()
    );

    // Going away closes the window, and work brings new stock.
    state
        .close_inventory(USER, fixture.player.id(), &fixture.inventory)
        .await
        .unwrap();
    fixture.mobs().mind_shops(&items, 20).unwrap();
    let trade = fixture.trade(id);
    assert_eq!(
        (trade.offers[0].uses, trade.restocks, trade.restocked),
        (0, 1, 20)
    );
    let open = |now| fixture.mobs().open_shop(other, 9, id, &items, now);
    let (first, _) = open(21).unwrap().unwrap();

    // A sale that is known to the trader only later still counts for the next
    // window, and a window of an earlier visit sells nothing.
    let stalls = || state.players.stalls();
    assert!(stalls().pay(id, first.visit));
    assert!(open(22).unwrap().is_none());
    let news = ShopNews::Sold {
        by: other,
        visit: first.visit,
        lines: vec![0],
    };
    stalls().paid(id, Some(news));
    let (second, _) = open(22).unwrap().unwrap();
    assert_eq!(second.deals[0].uses, 1);
    assert!(!stalls().pay(id, first.visit));
    // The end of the first visit does not close the second one.
    fixture.players_leave(id, first.visit);
    assert!(open(23).unwrap().is_some());
    assert!(!stalls().pay(id, second.visit));

    // An untrained villager forgets its work with the workplace, a trained
    // one keeps it.
    let air = blocks.resolve("minecraft:air", &BTreeMap::new()).unwrap();
    world.edit_blocks(vec![([3, 64, 1], air.0)]).await.unwrap();
    fixture.players_leave(id, open(24).unwrap().unwrap().0.visit);
    fixture.mobs().mind_shops(&items, 30).unwrap();
    let trade = fixture.trade(id);
    assert_eq!((trade.craft != 0, trade.site), (trade.xp > 0, None));
}
