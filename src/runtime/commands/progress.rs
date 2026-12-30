//! /advancement and /recipe.
use super::{select::namespaced, *};
use crate::runtime::journal::{Reach, chosen};
use std::collections::BTreeSet;

fn whom(players: &[crate::players::PlayerSnapshot]) -> String {
    match players {
        [player] => player.name.clone(),
        _ => format!("{} players", players.len()),
    }
}

impl State {
    pub(super) async fn advancement_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [action, targets, rest @ ..] = args else {
            return usage(command);
        };
        let grant = match action.as_str() {
            "grant" => true,
            "revoke" => false,
            _ => return usage(command),
        };
        let players = self.select_players(source, targets).await?;
        let tree = self.players.journals.tree();
        let find = |name: &String| {
            let id = namespaced(name);
            tree.find(&id)
                .ok_or_else(|| format!("Unknown advancement '{id}'"))
        };
        let mut criterion = None;
        let picked: BTreeSet<usize> = match rest {
            [word] if word == "everything" => (0..tree.list.len()).collect(),
            [word, name, words @ ..] => {
                let reach = match word.as_str() {
                    "only" => Reach::Only,
                    "from" => Reach::From,
                    "until" => Reach::Until,
                    "through" => Reach::Through,
                    _ => return usage(command),
                };
                if !words.is_empty() {
                    if reach != Reach::Only {
                        return usage(command);
                    }
                    criterion = Some(words.join(" "));
                }
                chosen(&tree, find(name)?, reach)
            }
            _ => return usage(command),
        };
        let what = match picked.iter().next() {
            Some(index) if picked.len() == 1 => {
                let title = format!("[{}]", tree.title(*index));
                if let Some(criterion) = &criterion {
                    let mut known = tree.list[*index].criteria.iter();
                    if !known.any(|one| one.name == *criterion) {
                        return Err(format!(
                            "The advancement {title} does not contain the criterion '{criterion}'"
                        )
                        .into());
                    }
                    format!("criterion '{criterion}' of advancement {title}")
                } else {
                    format!("the advancement {title}")
                }
            }
            _ => format!("{} advancements", picked.len()),
        };
        let mut count = 0;
        for player in &players {
            count += self
                .change_progress(player.uuid, &tree, &picked, criterion.as_deref(), grant)
                .await?;
        }
        let whom = whom(&players);
        if count == 0 {
            let what = what.trim_start_matches("the ");
            let it = if picked.len() == 1 { "it" } else { "them" };
            return Err(if grant {
                format!("Couldn't grant {what} to {whom} as they already have {it}")
            } else {
                format!("Couldn't revoke {what} from {whom} as they don't have {it}")
            }
            .into());
        }
        outcome(count);
        Ok(vec![if grant {
            format!("Granted {what} to {whom}")
        } else {
            format!("Revoked {what} from {whom}")
        }])
    }

    pub(super) async fn recipe_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [action, targets, name] = args else {
            return usage(command);
        };
        let give = match action.as_str() {
            "give" => true,
            "take" => false,
            _ => return usage(command),
        };
        let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
        let book = &inventories.crafting().book;
        let players = self.select_players(source, targets).await?;
        let recipes: Vec<String> = if name == "*" {
            book.names().cloned().collect()
        } else {
            let name = namespaced(name);
            if !book.exists(&name) {
                return Err(format!("Unknown recipe: {name}").into());
            }
            vec![name]
        };
        let mut count = 0;
        for player in &players {
            let names = recipes.iter().map(String::as_str);
            count += if give {
                self.unlock_recipes(player.uuid, names).await?
            } else {
                self.forget_recipes(player.uuid, names)?
            };
        }
        if count == 0 {
            return Err(if give {
                "No new recipes were learned"
            } else {
                "No recipes could be forgotten"
            }
            .into());
        }
        outcome(count);
        // The original names all chosen recipes here, not only the new ones.
        let (count, whom) = (recipes.len(), whom(&players));
        Ok(vec![if give {
            format!("Unlocked {count} recipe(s) for {whom}")
        } else {
            format!("Took {count} recipe(s) from {whom}")
        }])
    }
}
