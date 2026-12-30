//! The goods of a villager as they stand in the open trade window.
use crate::{ItemCatalog, ItemError, ItemStack, Slot, encode_server_stack};
use zerqon_protocol::codec::put_varint;

/// One line of the window. What it wants has the price without discounts as its
/// count.
#[derive(Clone, Debug, PartialEq)]
pub struct Deal {
    pub wants: ItemStack,
    pub also: Option<ItemStack>,
    pub gives: ItemStack,
    pub uses: u16,
    pub max_uses: u16,
    pub xp: u16,
    /// How much demand and reputation move the price.
    pub rate: f32,
    /// What this player pays more, or less if it is negative.
    pub special: i32,
    pub demand: i32,
}

/// Whether a stack is what the trader asks for. It may be worn or named.
pub(crate) fn fits(wanted: &ItemStack, found: &ItemStack) -> bool {
    wanted.item() == found.item()
        && wanted
            .patch()
            .added()
            .iter()
            .all(|(id, value)| found.patch().added().get(id) == Some(value))
}

impl Deal {
    pub fn price(&self, catalog: &ItemCatalog) -> Result<u8, ItemError> {
        let base = i32::from(self.wants.count());
        let demand = ((base * self.demand) as f32 * self.rate).floor() as i32;
        let most = i32::from(catalog.effective_max_stack(&self.wants)?).max(1);
        Ok((base + demand.max(0) + self.special).clamp(1, most) as u8)
    }

    pub fn sold_out(&self) -> bool {
        self.uses >= self.max_uses
    }

    fn satisfied(
        &self,
        catalog: &ItemCatalog,
        first: &Slot,
        second: &Slot,
    ) -> Result<bool, ItemError> {
        let Some(first) = first else {
            return Ok(false);
        };
        if !fits(&self.wants, first) || first.count() < self.price(catalog)? {
            return Ok(false);
        }
        Ok(match (&self.also, second) {
            (None, None) => true,
            (Some(also), Some(second)) => fits(also, second) && second.count() >= also.count(),
            _ => false,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Market {
    /// The entity that trades.
    pub trader: i32,
    pub deals: Vec<Deal>,
    pub level: u8,
    pub xp: u32,
    /// Shows how much is missing to the next level.
    pub progress: bool,
    pub restocks: bool,
    /// The line that the player chose.
    pub hint: usize,
    /// Lines sold since the server looked last.
    pub sold: Vec<usize>,
    /// Which opening of the shop this window belongs to.
    pub visit: u64,
    /// All sales of this window.
    pub trades: u64,
}

impl Market {
    fn matching(
        &self,
        catalog: &ItemCatalog,
        first: &Slot,
        second: &Slot,
    ) -> Result<Option<usize>, ItemError> {
        if self.hint > 0
            && let Some(deal) = self.deals.get(self.hint)
        {
            let fits = deal.satisfied(catalog, first, second)?;
            return Ok(fits.then_some(self.hint));
        }
        for (index, deal) in self.deals.iter().enumerate() {
            if deal.satisfied(catalog, first, second)? {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// The deal for what was laid down and whether it lies the other way round.
    fn find(
        &self,
        catalog: &ItemCatalog,
        slots: &[Slot],
    ) -> Result<Option<(usize, bool)>, ItemError> {
        let [first, second] = slots else {
            return Err(ItemError::Invalid("wrong trade size"));
        };
        let (first, second, moved) = match first {
            None => (second, &None, true),
            Some(_) => (first, second, false),
        };
        for (first, second, turned) in [(first, second, moved), (second, first, !moved)] {
            if let Some(index) = self.matching(catalog, first, second)?
                && !self.deals[index].sold_out()
            {
                return Ok(Some((index, turned)));
            }
        }
        Ok(None)
    }

    pub fn result(&self, catalog: &ItemCatalog, slots: &[Slot]) -> Result<Slot, ItemError> {
        let found = self.find(catalog, slots)?;
        Ok(found.map(|(index, _)| self.deals[index].gives.clone()))
    }

    /// Takes the price for one deal.
    pub(crate) fn pay(
        &mut self,
        catalog: &ItemCatalog,
        slots: &mut [Slot],
    ) -> Result<(), ItemError> {
        let (index, turned) = self
            .find(catalog, slots)?
            .ok_or(ItemError::Invalid("nothing to trade"))?;
        let deal = &mut self.deals[index];
        let price = deal.price(catalog)?;
        let also = deal.also.as_ref().map_or(0, ItemStack::count);
        for (slot, cost) in [(usize::from(turned), price), (usize::from(!turned), also)] {
            if cost > 0
                && let Some(stack) = slots[slot].take()
                && stack.count() > cost
            {
                slots[slot] = Some(stack.with_count(stack.count() - cost)?);
            }
        }
        deal.uses += 1;
        self.trades += 1;
        self.sold.push(index);
        Ok(())
    }

    /// What the chosen line asks for.
    pub(crate) fn wishes(&self, index: usize) -> Option<[Option<&ItemStack>; 2]> {
        let deal = self.deals.get(index)?;
        Some([Some(&deal.wants), deal.also.as_ref()])
    }

    pub fn encode(
        &self,
        container: i32,
        catalog: &ItemCatalog,
        out: &mut Vec<u8>,
    ) -> Result<(), ItemError> {
        put_varint(container, out);
        put_varint(self.deals.len() as i32, out);
        for deal in &self.deals {
            cost(&deal.wants, catalog, out)?;
            encode_server_stack(&Some(deal.gives.clone()), catalog, out)?;
            out.push(u8::from(deal.also.is_some()));
            if let Some(also) = &deal.also {
                cost(also, catalog, out)?;
            }
            out.push(u8::from(deal.sold_out()));
            for number in [
                i32::from(deal.uses),
                i32::from(deal.max_uses),
                i32::from(deal.xp),
                deal.special,
            ] {
                out.extend(number.to_be_bytes());
            }
            out.extend(deal.rate.to_be_bytes());
            out.extend(deal.demand.to_be_bytes());
        }
        put_varint(i32::from(self.level), out);
        put_varint(self.xp as i32, out);
        out.push(u8::from(self.progress));
        out.push(u8::from(self.restocks));
        Ok(())
    }
}

/// An item with its count and the components that it must have.
fn cost(stack: &ItemStack, catalog: &ItemCatalog, out: &mut Vec<u8>) -> Result<(), ItemError> {
    let mut wire = Vec::new();
    encode_server_stack(&Some(stack.clone()), catalog, &mut wire)?;
    // The count is one byte, then come the item and the numbers of added and
    // removed components, of which there are only a few.
    let item = wire[1..].iter().take_while(|byte| **byte >= 0x80).count() + 1;
    out.extend_from_slice(&wire[1..=item]);
    put_varint(i32::from(stack.count()), out);
    out.push(wire[item + 1]);
    out.extend_from_slice(&wire[item + 3..]);
    Ok(())
}
