//! XLSX export: Expenses (colour-coded rows), Summary, Info.

use super::{HEADERS, rows, summary};
use crate::dates::MONTHS_LONG;
use crate::ledger::Book;
use crate::merchants::parse_color;
use anyhow::Result;
use rust_xlsxwriter::{Color, ExcelDateTime, Format, FormatAlign, FormatBorder, Workbook, Worksheet};
use std::collections::BTreeMap;

/// Provenance written to the Info sheet.
#[derive(Debug, Clone, Default)]
pub struct Info {
    pub ledger_commit: String,
    pub generated: String,
    pub verify_status: String,
}

const PALETTE: [u32; 12] =
    [0xFCE5CD, 0xD9EAD3, 0xCFE2F3, 0xFFF2CC, 0xEAD1DC, 0xD0E0E3, 0xF4CCCC, 0xD9D2E9, 0xE6B8AF, 0xC9DAF8, 0xB6D7A8, 0xFFE599];

fn is_dark(rgb: u32) -> bool {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    // perceived luminance
    (r * 299 + g * 587 + b * 114) / 1000 < 128
}

fn merchant_colors(book: &Book, year: i16) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    let mut i = 0;
    let mut keys: Vec<&String> = book.ledger(year).map(|l| l.expenses.iter().map(|e| &e.merchant).collect()).unwrap_or_default();
    keys.sort();
    keys.dedup();
    for k in keys {
        let c = book.merchants.get(k).and_then(|m| m.color.as_deref()).and_then(|c| parse_color(c).ok());
        let c = c.unwrap_or_else(|| {
            let c = PALETTE[i % PALETTE.len()];
            i += 1;
            c
        });
        out.insert(k.clone(), c);
    }
    out
}

const MONEY: &str = "$#,##0.00;$(#,##0.00)";

pub fn build(book: &Book, year: i16, info: &Info) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    let header = Format::new()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(Color::RGB(0x6AA84F))
        .set_border_bottom(FormatBorder::Thin);

    // Expenses
    {
        let ws: &mut Worksheet = wb.add_worksheet();
        ws.set_name(format!("Expenses {year}"))?;
        for (c, h) in HEADERS.iter().enumerate() {
            ws.write_string_with_format(0, c as u16, *h, &header)?;
        }
        let colors = merchant_colors(book, year);
        let rs = rows(book, year);
        for (i, r) in rs.iter().enumerate() {
            let row = i as u32 + 1;
            let bg = colors.get(&r.merchant_key).copied().unwrap_or(0xFFFFFF);
            let fg = if is_dark(bg) { Color::White } else { Color::Black };
            let base = Format::new().set_background_color(Color::RGB(bg)).set_font_color(fg);
            let date_f = base.clone().set_num_format("dd mmm yyyy").set_align(FormatAlign::Right);
            let money_f = base.clone().set_num_format(MONEY);
            let pct_f = base.clone().set_num_format("0.00%");
            let dt = ExcelDateTime::from_ymd(r.date.year() as u16, r.date.month() as u8, r.date.day() as u8)?;
            ws.write_datetime_with_format(row, 0, &dt, &date_f)?;
            ws.write_string_with_format(row, 1, &r.product, &base)?;
            ws.write_string_with_format(row, 2, &r.merchant, &base)?;
            ws.write_string_with_format(row, 3, &r.description, &base)?;
            ws.write_string_with_format(row, 4, &r.category, &base)?;
            ws.write_number_with_format(row, 5, r.amount.as_f64(), &money_f)?;
            ws.write_string_with_format(row, 6, &r.payment, &base)?;
            ws.write_number_with_format(row, 7, r.pct.as_fraction_f64(), &pct_f)?;
            ws.write_number_with_format(row, 8, r.deductible.as_f64(), &money_f)?;
            ws.write_string_with_format(row, 9, &r.invoice_receipt, &base)?;
            ws.write_string_with_format(row, 10, &r.notes, &base)?;
            ws.write_number_with_format(row, 11, r.total.as_f64(), &money_f)?;
            ws.write_number_with_format(row, 12, r.total_deductible.as_f64(), &money_f)?;
            ws.write_string_with_format(row, 13, &r.id, &base)?;
            ws.write_string_with_format(row, 14, &r.documents, &base)?;
        }
        ws.set_freeze_panes(1, 0)?;
        ws.autofilter(0, 0, rs.len() as u32, (HEADERS.len() - 1) as u16)?;
        for (c, w) in [12.0, 40.0, 32.0, 50.0, 40.0, 12.0, 42.0, 12.0, 12.0, 34.0, 60.0, 14.0, 14.0, 11.0, 60.0].iter().enumerate() {
            ws.set_column_width(c as u16, *w)?;
        }
    }

    // Summary
    {
        let s = summary(book, year);
        let ws = wb.add_worksheet();
        ws.set_name("Summary")?;
        let bold = Format::new().set_bold();
        let money = Format::new().set_num_format(MONEY);
        let money_b = Format::new().set_bold().set_num_format(MONEY);
        let mut row: u32 = 0;
        let section = |ws: &mut Worksheet, title: &str, items: Vec<(String, super::Bucket)>, row: &mut u32| -> Result<()> {
            for (c, h) in [title, "Count", "Total", "Deductible"].iter().enumerate() {
                ws.write_string_with_format(*row, c as u16, *h, &header)?;
            }
            *row += 1;
            for (name, b) in items {
                ws.write_string(*row, 0, &name)?;
                ws.write_number(*row, 1, b.count as f64)?;
                ws.write_number_with_format(*row, 2, b.total.as_f64(), &money)?;
                ws.write_number_with_format(*row, 3, b.deductible.as_f64(), &money)?;
                *row += 1;
            }
            *row += 1;
            Ok(())
        };
        ws.write_string_with_format(row, 0, format!("{} — {year}", book.config.business_name), &bold)?;
        row += 1;
        ws.write_string_with_format(row, 0, "Total expenses", &bold)?;
        ws.write_number_with_format(row, 2, s.total.total.as_f64(), &money_b)?;
        row += 1;
        ws.write_string_with_format(row, 0, "Total deductible", &bold)?;
        ws.write_number_with_format(row, 3, s.total.deductible.as_f64(), &money_b)?;
        row += 1;
        ws.write_string_with_format(row, 0, "Entries", &bold)?;
        ws.write_number(row, 1, s.total.count as f64)?;
        row += 2;
        section(ws, "Category", s.by_category.into_iter().collect(), &mut row)?;
        section(ws, "Month", s.by_month.into_iter().map(|(m, b)| (MONTHS_LONG[(m - 1) as usize].to_string(), b)).collect(), &mut row)?;
        section(ws, "Merchant", s.by_merchant.into_iter().collect(), &mut row)?;
        ws.set_column_width(0, 48.0)?;
        ws.set_column_width(1, 8.0)?;
        ws.set_column_width(2, 14.0)?;
        ws.set_column_width(3, 14.0)?;
    }

    // Info
    {
        let ws = wb.add_worksheet();
        ws.set_name("Info")?;
        let l = book.ledger(year);
        let no_doc = l.map(|l| l.expenses.iter().filter(|e| e.documents.is_empty()).count()).unwrap_or(0);
        let overrides = l.map(|l| l.expenses.iter().map(|e| e.overrides.len()).sum::<usize>()).unwrap_or(0);
        let items: Vec<(&str, String)> = vec![
            ("Generated by", "bk (bookkeeper) — do not edit; regenerate from the ledger".into()),
            ("Generated at", info.generated.clone()),
            ("Ledger commit", info.ledger_commit.clone()),
            ("Verify status", info.verify_status.clone()),
            ("Entries without a document", no_doc.to_string()),
            ("Check overrides in use", overrides.to_string()),
        ];
        for (i, (k, v)) in items.iter().enumerate() {
            ws.write_string_with_format(i as u32, 0, *k, &Format::new().set_bold())?;
            ws.write_string(i as u32, 1, v)?;
        }
        ws.set_column_width(0, 30.0)?;
        ws.set_column_width(1, 70.0)?;
    }

    Ok(wb.save_to_buffer()?)
}
