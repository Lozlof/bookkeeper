//! Missing recurring charges: a template with a cadence whose next expected
//! charge is overdue (past the grace period) with no newer entry.

use crate::checks::Finding;
use crate::dates::{add_months, days_between, sheet};
use crate::ledger::Book;
use crate::merchants::Cadence;
use jiff::civil::Date;

pub fn gaps(book: &Book, today: Date) -> Vec<Finding> {
    let grace = book.config.tolerances.gap_grace_days;
    let mut out = vec![];
    for (mkey, m) in &book.merchants.0 {
        for (tname, t) in &m.templates {
            let (Some(cad), true) = (t.cadence, t.active) else { continue };
            let last = book
                .all_expenses()
                .filter(|e| &e.merchant == mkey && e.template.as_deref() == Some(tname.as_str()) && !e.amount.is_negative())
                .map(|e| e.date)
                .max();
            let Some(last) = last else { continue };
            let expected = match cad {
                Cadence::Monthly => add_months(last, 1),
                Cadence::Yearly => add_months(last, 12),
            };
            let late = days_between(expected, today);
            if late > grace {
                out.push(Finding::info(
                    "GAP",
                    None,
                    format!(
                        "{} / {}: last charge {}, next expected around {} ({late} days ago). Add it, or set `active = false` if cancelled.",
                        m.legal_name,
                        t.product,
                        sheet(last),
                        sheet(expected)
                    ),
                ));
            }
        }
    }
    out
}
