//! The player's one vote for a game (protocol §3.7): the owner of a paid
//! license sends a like or a dislike to its Receipt, once. The numbers on the
//! record are for display only: they decide nothing.

use crate::core::sign::{send_after_window, Outgoing, Sent, Window};
use crate::core::wallet_commands::wallet_address;
use crate::releases::SERVICE_VALUE;
use crate::ton_reads;
use crate::work::text;
use dodged_sdk_proto::ids::GameKey;

/// «Нравится» / «Не нравится» on the page of a game: the sent message. Only the owner of a license that has not voted yet may send it;
/// the contract refuses anybody else as well.
#[tauri::command]
pub async fn game_vote(
    showcase: tauri::State<'_, crate::catalog::Showcase>,
    game_key: GameKey,
    like: bool,
) -> Result<Sent, String> {
    let showcase = showcase.inner().clone();
    let sent = crate::work::blocking(move || vote(game_key, like)).await?;
    showcase.invalidate_card(game_key);
    showcase.refresh_card_later(game_key, std::time::Duration::from_secs(20));
    Ok(sent)
}

fn vote(game: GameKey, like: bool) -> Result<Sent, String> {
    let owner = wallet_address().ok_or("Войдите в аккаунт, чтобы голосовать.")?;
    let license = ton_reads::license(game, &owner).map_err(text)?;
    if !license.paid {
        return Err("Голосовать может только тот, кто купил игру.".into());
    }
    if license.voted {
        return Err("Вы уже отдали свой голос за эту игру.".into());
    }
    let body = dodged_ton::body::vote(dodged_ton::new_query_id(), like).map_err(text)?;
    let prices = ton_reads::prices().map_err(text)?;
    let budget = dodged_ton::fees::vote_budget(ton_reads::family(), &prices);
    let message = Outgoing {
        dest: license.address.clone(),
        value_nanoton: vote_value(u128::try_from(budget).map_err(text)?),
        body,
        init: None,
        bounce: true,
    };
    let hash = send_after_window(Window::Direct, || Ok(vec![message]))?
        .ok_or("Голос не отправлен.")?;
    ton_reads::note_vote_sent(game, &owner);
    Ok(Sent { hash })
}

/// The value of a `Vote` with the vote budget `budget` priced by the proven
/// network config: the contract wants the budget and the rent debt of the
/// Receipt (protocol §3.7, B-01; less is 408). The debt is not read:
/// `SERVICE_VALUE` on top covers decades of it (protocol §3.10) however the
/// gas prices grow; what is not spent comes back as `Excess`.
fn vote_value(budget: u128) -> u128 {
    budget + u128::from(SERVICE_VALUE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room for the rent debt stays whole however large the budget is.
    #[test]
    fn a_vote_carries_the_budget_and_room_for_the_debt() {
        let service = u128::from(SERVICE_VALUE);
        for budget in [0, service / 10, service, 4 * service] {
            assert_eq!(vote_value(budget) - budget, service, "{budget}");
        }
    }
}
