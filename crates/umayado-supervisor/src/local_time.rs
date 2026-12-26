use umayado_ui_model::shelf::LocalTime;

/// `ms` milliseconds since 1970-01-01T00:00:00Z, read in the local time zone.
///
/// On Windows this asks the system for the civil time at that instant, so
/// daylight saving and the year boundary follow its time zone rules. Other
/// targets use UTC.
#[must_use]
pub fn local_time(ms: u64) -> LocalTime {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

        const EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
        let ticks = ms.saturating_mul(10_000).saturating_add(EPOCH_AS_FILETIME);
        let filetime = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        // SAFETY: both calls only read a live FILETIME and write into live,
        // correctly sized SYSTEMTIME out-pointers for the duration of the call.
        let converted = unsafe {
            FileTimeToSystemTime(&filetime, &mut utc)
                .and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local))
        };
        if converted.is_ok() {
            return from_systemtime(local);
        }
    }
    utc_local_time(ms)
}

#[cfg(windows)]
fn from_systemtime(time: windows::Win32::Foundation::SYSTEMTIME) -> LocalTime {
    LocalTime::new(
        i32::from(time.wYear),
        u8::try_from(time.wMonth).unwrap_or(0),
        u8::try_from(time.wDay).unwrap_or(0),
        u8::try_from(time.wHour).unwrap_or(0),
        u8::try_from(time.wMinute).unwrap_or(0),
        u8::try_from(time.wSecond).unwrap_or(0),
    )
}

fn utc_local_time(ms: u64) -> LocalTime {
    let total_seconds = ms / 1_000;
    let days = total_seconds / 86_400;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    LocalTime::new(
        year,
        month,
        day,
        (seconds_of_day / 3_600) as u8,
        ((seconds_of_day / 60) % 60) as u8,
        (seconds_of_day % 60) as u8,
    )
}

fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u8, day as u8)
}

#[cfg(all(test, not(miri)))]
mod local_time_tests {
    use super::*;

    const DAY: u64 = 86_400_000;
    const HOUR: u64 = 3_600_000;
    const MINUTE: u64 = 60_000;

    fn at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> LocalTime {
        LocalTime::new(year, month, day, hour, minute, 0)
    }

    #[test]
    fn utc_calendar_handles_leap_years_and_the_year_boundary() {
        assert_eq!(utc_local_time(0), at(1970, 1, 1, 0, 0));
        assert_eq!(utc_local_time(999), at(1970, 1, 1, 0, 0));
        assert_eq!(utc_local_time(999 + DAY), at(1970, 1, 2, 0, 0));
        assert_eq!(
            utc_local_time(1_735_689_599_000),
            LocalTime::new(2024, 12, 31, 23, 59, 59)
        );
        assert_eq!(utc_local_time(1_735_689_600_000), at(2025, 1, 1, 0, 0));
        assert_eq!(
            utc_local_time(1_709_210_096_000),
            LocalTime::new(2024, 2, 29, 12, 34, 56)
        );
        assert_eq!(utc_local_time(951_782_400_000), at(2000, 2, 29, 0, 0));
        assert_eq!(utc_local_time(949_363_200_000), at(2000, 2, 1, 0, 0));
        assert_eq!(utc_local_time(949_363_200_000 - DAY), at(2000, 1, 31, 0, 0));
        assert_eq!(
            utc_local_time(1_735_603_200_000 + 14 * HOUR + 7 * MINUTE),
            LocalTime::new(2024, 12, 31, 14, 7, 0)
        );
    }

    #[cfg(windows)]
    mod windows_time {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{
            FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime,
        };

        use super::*;

        fn utc_systemtime(ms: u64) -> SYSTEMTIME {
            let ticks = ms
                .saturating_mul(10_000)
                .saturating_add(116_444_736_000_000_000);
            let filetime = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            let mut utc = SYSTEMTIME::default();
            // SAFETY: live filetime and a live SYSTEMTIME out-pointer.
            let converted = unsafe { FileTimeToSystemTime(&filetime, &mut utc) };
            assert!(converted.is_ok());
            utc
        }

        fn systemtime(local: LocalTime) -> SYSTEMTIME {
            SYSTEMTIME {
                wYear: u16::try_from(local.year).unwrap_or(0),
                wMonth: u16::from(local.month),
                wDay: u16::from(local.day),
                wHour: u16::from(local.hour),
                wMinute: u16::from(local.minute),
                wSecond: u16::from(local.second),
                ..SYSTEMTIME::default()
            }
        }

        fn instant_offset_minutes(ms: u64, local: LocalTime) -> i64 {
            let days = days_from_civil(local.year, local.month, local.day);
            let pseudo_ms = days * DAY as i64
                + i64::from(local.hour) * 3_600_000
                + i64::from(local.minute) * 60_000
                + i64::from(local.second) * 1_000;
            (pseudo_ms - ms as i64) / 60_000
        }

        fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
            let y = i64::from(year) - i64::from(month <= 2);
            let era = y.div_euclid(400);
            let yoe = y - era * 400;
            let mp = if month > 2 {
                i64::from(month) - 3
            } else {
                i64::from(month) + 9
            };
            let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            era * 146_097 + doe - 719_468
        }

        #[test]
        fn local_time_round_trips_at_the_year_boundary_and_around_dst() {
            let instants = [
                0_u64,
                1_735_687_800_000,
                1_735_689_599_000,
                1_735_689_600_000,
                1_735_691_400_000,
                1_735_776_000_000,
                1_710_050_400_000,
                1_710_054_000_000,
                1_710_057_600_000,
                1_730_590_200_000,
                1_730_602_800_000,
                1_730_620_800_000,
            ];
            for ms in instants {
                let utc = utc_systemtime(ms);
                let local = local_time(ms);
                assert_eq!(
                    local_time(ms),
                    local,
                    "the same instant gave two local readings"
                );
                let mut back = SYSTEMTIME::default();
                let local_sys = systemtime(local);
                // SAFETY: live local SYSTEMTIME and a live out-pointer.
                let result =
                    unsafe { TzSpecificLocalTimeToSystemTime(None, &local_sys, &mut back) };
                assert!(result.is_ok(), "reverse conversion failed for {ms}");
                assert_eq!(back.wYear, utc.wYear, "{ms}");
                assert_eq!(back.wMonth, utc.wMonth, "{ms}");
                assert_eq!(back.wDay, utc.wDay, "{ms}");
                assert_eq!(back.wHour, utc.wHour, "{ms}");
                assert_eq!(back.wMinute, utc.wMinute, "{ms}");
                assert_eq!(back.wSecond, utc.wSecond, "{ms}");
            }
        }

        #[test]
        fn local_time_follows_the_system_offset_in_summer_and_winter() {
            let winter = 1_736_942_400_000;
            let summer = 1_752_580_800_000;
            let winter_local = local_time(winter);
            let summer_local = local_time(summer);
            let winter_offset = instant_offset_minutes(winter, winter_local);
            let summer_offset = instant_offset_minutes(summer, summer_local);
            assert!((-14 * 60..=14 * 60).contains(&winter_offset));
            assert!((-14 * 60..=14 * 60).contains(&summer_offset));
            if winter_offset != summer_offset {
                assert_eq!((summer_offset - winter_offset) % 15, 0);
                assert_ne!(summer_offset, winter_offset);
            }
            let utc = utc_systemtime(summer);
            let mut expected = SYSTEMTIME::default();
            // SAFETY: live utc SYSTEMTIME and a live out-pointer.
            let ok = unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut expected).is_ok() };
            assert!(ok);
            assert_eq!(summer_local, from_systemtime(expected));
        }
    }
}
