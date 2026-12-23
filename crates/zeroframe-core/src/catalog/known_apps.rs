//! Win11Debloat's 161 rated Appx packages.
//! Faithful Rust port of `Zeroframe.Core/Catalog/KnownApps.cs`.
//!
//! The app packages Win11Debloat rates, from its `Config/Apps.json` (the Appx entries) and English names from
//! `Config/Languages/en-US/Apps.json` at commit `3ecb01efa057078ca022de7d370109eb1839f982` (2026-10-25).
//! Its WinGet entries (Store ids, not package names) are left out. Copied under Win11Debloat's licence:
//!
//! MIT License
//!
//! Copyright (c) 2020 Raphire (https://github.com/Raphire)
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use crate::model::Source;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Win11Debloat's recommendation for removing an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppRating {
    Safe,
    Optional,
    Unsafe,
}

/// One rated app package from Win11Debloat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownApp {
    /// Win11Debloat's id, matched anywhere in a package name (case-insensitively).
    pub app_id: &'static str,
    pub rating: AppRating,
    /// Win11Debloat's English name for the app.
    pub name: &'static str,
}

const fn app(app_id: &'static str, rating: AppRating, name: &'static str) -> KnownApp {
    KnownApp {
        app_id,
        rating,
        name,
    }
}

pub struct KnownApps;

impl KnownApps {
    pub fn source() -> Source {
        Source {
            label: "Win11Debloat Apps.json".to_owned(),
            url: "https://github.com/Raphire/Win11Debloat/blob/3ecb01efa057078ca022de7d370109eb1839f982/Config/Apps.json"
                .to_owned(),
        }
    }

    pub const ALL: &'static [KnownApp] = &[
        app(
            "Clipchamp.Clipchamp",
            AppRating::Safe,
            "Microsoft Clipchamp",
        ),
        app("Microsoft.3DBuilder", AppRating::Safe, "3D Builder"),
        app("Microsoft.549981C3F5F10", AppRating::Safe, "Cortana"),
        app("Microsoft.BingFinance", AppRating::Safe, "MSN Money"),
        app(
            "Microsoft.BingFoodAndDrink",
            AppRating::Safe,
            "MSN Food & Drink",
        ),
        app(
            "Microsoft.BingHealthAndFitness",
            AppRating::Safe,
            "MSN Health & Fitness",
        ),
        app("Microsoft.BingNews", AppRating::Safe, "Microsoft News"),
        app("Microsoft.BingSports", AppRating::Safe, "MSN Sports"),
        app(
            "Microsoft.BingTranslator",
            AppRating::Safe,
            "Microsoft Translator",
        ),
        app("Microsoft.BingTravel", AppRating::Safe, "MSN Travel"),
        app("Microsoft.BingWeather", AppRating::Safe, "MSN Weather"),
        app(
            "Microsoft.Windows.AIHub",
            AppRating::Safe,
            "Copilot+ AI Hub",
        ),
        app(
            "Microsoft.PCManager",
            AppRating::Safe,
            "Microsoft PC Manager",
        ),
        app(
            "Microsoft.MicrosoftPCManager",
            AppRating::Safe,
            "Microsoft PC Manager",
        ),
        app("Microsoft.Getstarted", AppRating::Safe, "Tips"),
        app("Microsoft.Messaging", AppRating::Safe, "Operator messages"),
        app("Microsoft.Microsoft3DViewer", AppRating::Safe, "3D Viewer"),
        app("Microsoft.MicrosoftJournal", AppRating::Safe, "Journal"),
        app(
            "Microsoft.MicrosoftOfficeHub",
            AppRating::Safe,
            "Microsoft 365 Copilot",
        ),
        app(
            "Microsoft.MicrosoftPowerBIForWindows",
            AppRating::Safe,
            "Power BI",
        ),
        app(
            "Microsoft.MicrosoftSolitaireCollection",
            AppRating::Safe,
            "Microsoft Solitaire Collection",
        ),
        app(
            "Microsoft.MicrosoftStickyNotes",
            AppRating::Safe,
            "Sticky Notes",
        ),
        app(
            "Microsoft.MixedReality.Portal",
            AppRating::Safe,
            "Mixed Reality Portal",
        ),
        app(
            "Microsoft.NetworkSpeedTest",
            AppRating::Safe,
            "Network Speed Test",
        ),
        app(
            "Microsoft.Office.OneNote",
            AppRating::Safe,
            "OneNote for Windows 10 (Legacy)",
        ),
        app("Microsoft.Office.Sway", AppRating::Safe, "Sway"),
        app("Microsoft.OneConnect", AppRating::Safe, "Mobile Plans"),
        app("Microsoft.Print3D", AppRating::Safe, "Print 3D"),
        app(
            "Microsoft.PowerAutomateDesktop",
            AppRating::Safe,
            "Power Automate",
        ),
        app("Microsoft.SkypeApp", AppRating::Safe, "Skype (UWP)"),
        app("Microsoft.Todos", AppRating::Safe, "Microsoft To Do"),
        app(
            "Microsoft.Windows.DevHome",
            AppRating::Safe,
            "Windows Advanced Settings (Dev Home)",
        ),
        app("Microsoft.WindowsAlarms", AppRating::Safe, "Clock"),
        app(
            "Microsoft.WindowsFeedbackHub",
            AppRating::Safe,
            "Feedback Hub",
        ),
        app("Microsoft.WindowsMaps", AppRating::Safe, "Windows Maps"),
        app(
            "Microsoft.WindowsSoundRecorder",
            AppRating::Safe,
            "Sound Recorder",
        ),
        app(
            "Microsoft.XboxApp",
            AppRating::Safe,
            "Xbox Console Companion",
        ),
        app("Microsoft.ZuneVideo", AppRating::Safe, "Movies & TV"),
        app(
            "MicrosoftCorporationII.MicrosoftFamily",
            AppRating::Safe,
            "Microsoft Family Safety",
        ),
        app(
            "MicrosoftCorporationII.QuickAssist",
            AppRating::Safe,
            "Quick Assist",
        ),
        app("MicrosoftTeams", AppRating::Safe, "Microsoft Teams (Old)"),
        app("MSTeams", AppRating::Safe, "Microsoft Teams (New)"),
        app("ACGMediaPlayer", AppRating::Safe, "ACG Player"),
        app(
            "ActiproSoftwareLLC",
            AppRating::Safe,
            "Actipro apps (Code Writer)",
        ),
        app(
            "AdobeSystemsIncorporated.AdobePhotoshopExpress",
            AppRating::Safe,
            "Adobe Express Photos (formerly Photoshop Express)",
        ),
        app("Amazon.com.Amazon", AppRating::Safe, "Amazon"),
        app(
            "AmazonVideo.PrimeVideo",
            AppRating::Safe,
            "Prime Video for Windows",
        ),
        app("Asphalt8Airborne", AppRating::Safe, "Asphalt 8: Airborne"),
        app("AutodeskSketchBook", AppRating::Safe, "Autodesk SketchBook"),
        app("CaesarsSlotsFreeCasino", AppRating::Safe, "Caesars Slots"),
        app("COOKINGFEVER", AppRating::Safe, "Cooking Fever"),
        app(
            "CyberLinkMediaSuiteEssentials",
            AppRating::Safe,
            "CyberLink Media Suite",
        ),
        app(
            "DisneyMagicKingdoms",
            AppRating::Safe,
            "Disney Magic Kingdoms",
        ),
        app("Disney.37853FC22B2CE", AppRating::Safe, "Disney+"),
        app("DrawboardPDF", AppRating::Safe, "Drawboard PDF"),
        app(
            "Duolingo-LearnLanguagesforFree",
            AppRating::Safe,
            "Duolingo",
        ),
        app("FACEBOOK.FACEBOOK", AppRating::Safe, "Facebook"),
        app(
            "FarmVille2CountryEscape",
            AppRating::Safe,
            "FarmVille 2: Country Escape",
        ),
        app("Flipboard", AppRating::Safe, "Flipboard"),
        app(
            "HiddenCity",
            AppRating::Safe,
            "Hidden City: Hidden Object Adventure",
        ),
        app("HULULLC.HULUPLUS", AppRating::Safe, "Hulu"),
        app("iHeartRadio", AppRating::Safe, "iHeartRadio"),
        app("Facebook.Instagram", AppRating::Safe, "Instagram"),
        app(
            "king.com.BubbleWitch3Saga",
            AppRating::Safe,
            "Bubble Witch 3 Saga",
        ),
        app(
            "king.com.CandyCrushSaga",
            AppRating::Safe,
            "Candy Crush Saga",
        ),
        app(
            "king.com.CandyCrushSodaSaga",
            AppRating::Safe,
            "Candy Crush Soda Saga",
        ),
        app("LinkedInforWindows", AppRating::Safe, "LinkedIn"),
        app("MarchofEmpires", AppRating::Safe, "March of Empires"),
        app("4DF9E0F8.Netflix", AppRating::Safe, "Netflix"),
        app("NYTCrossword", AppRating::Safe, "NYT Crossword"),
        app("OneCalendar", AppRating::Safe, "One Calendar"),
        app("PandoraMediaInc", AppRating::Safe, "Pandora"),
        app("PhototasticCollage", AppRating::Safe, "Phototastic Collage"),
        app(
            "PicsArt-PhotoStudio",
            AppRating::Safe,
            "Picsart Photo Editor",
        ),
        app(
            "PolarrPhotoEditorAcademicEdition",
            AppRating::Safe,
            "Polarr Pro Photo Editor",
        ),
        app(
            "flaregamesGmbH.RoyalRevolt",
            AppRating::Safe,
            "Royal Revolt! / Royal Revolt 2",
        ),
        app(
            "Sidia.LiveWallpaper",
            AppRating::Safe,
            "Samsung Live Wallpaper",
        ),
        app("SlingTV", AppRating::Safe, "Sling TV"),
        app("SpotifyAB.SpotifyMusic", AppRating::Safe, "Spotify"),
        app("BytedancePte.Ltd.TikTok", AppRating::Safe, "TikTok"),
        app("TuneInRadio", AppRating::Safe, "TuneIn Radio"),
        app("WinZipUniversal", AppRating::Safe, "WinZip Universal"),
        app(
            "Microsoft.BingSearch",
            AppRating::Optional,
            "Microsoft Bing (Search)",
        ),
        app("Microsoft.GamingApp", AppRating::Optional, "XBOX"),
        app("Microsoft.GetHelp", AppRating::Unsafe, "Get Help"),
        app(
            "Microsoft.M365Companions",
            AppRating::Optional,
            "Microsoft 365 Companions",
        ),
        app("Microsoft.MSPaint", AppRating::Optional, "Paint 3D"),
        app(
            "Microsoft.OutlookForWindows",
            AppRating::Optional,
            "Outlook",
        ),
        app("Microsoft.Paint", AppRating::Optional, "Paint"),
        app("Microsoft.People", AppRating::Safe, "Microsoft People"),
        app(
            "MicrosoftCorporationII.Windows365",
            AppRating::Optional,
            "Windows App",
        ),
        app(
            "Microsoft.RemoteDesktop",
            AppRating::Optional,
            "Remote Desktop",
        ),
        app(
            "Microsoft.ScreenSketch",
            AppRating::Optional,
            "Snipping Tool",
        ),
        app(
            "Microsoft.StartExperiencesApp",
            AppRating::Optional,
            "Start Experiences App (Widgets)",
        ),
        app("Microsoft.SurfaceHub", AppRating::Optional, "Surface"),
        app(
            "Microsoft.Whiteboard",
            AppRating::Optional,
            "Microsoft Whiteboard",
        ),
        app("Microsoft.Windows.Photos", AppRating::Optional, "Photos"),
        app(
            "Microsoft.WindowsCalculator",
            AppRating::Optional,
            "Calculator",
        ),
        app("Microsoft.WindowsCamera", AppRating::Optional, "Camera"),
        app(
            "Microsoft.windowscommunicationsapps",
            AppRating::Safe,
            "Mail and Calendar",
        ),
        app("Microsoft.WindowsNotepad", AppRating::Optional, "Notepad"),
        app(
            "Microsoft.WindowsStore",
            AppRating::Unsafe,
            "Microsoft Store",
        ),
        app("Microsoft.WindowsTerminal", AppRating::Unsafe, "Terminal"),
        app("Microsoft.Xbox.TCUI", AppRating::Unsafe, "Xbox Live (TCUI)"),
        app(
            "Microsoft.XboxGameOverlay",
            AppRating::Optional,
            "Xbox Game Overlay",
        ),
        app(
            "Microsoft.XboxGamingOverlay",
            AppRating::Optional,
            "Game Bar",
        ),
        app(
            "Microsoft.XboxIdentityProvider",
            AppRating::Unsafe,
            "Xbox Identity Provider",
        ),
        app(
            "Microsoft.XboxSpeechToTextOverlay",
            AppRating::Unsafe,
            "Game Speech Window",
        ),
        app("Microsoft.YourPhone", AppRating::Optional, "Phone Link"),
        app("Microsoft.ZuneMusic", AppRating::Optional, "Media Player"),
        app(
            "MicrosoftWindows.CrossDevice",
            AppRating::Optional,
            "Mobile devices",
        ),
        app(
            "MicrosoftWindows.Client.WebExperience",
            AppRating::Optional,
            "Windows Web Experience Pack",
        ),
        app(
            "Microsoft.WidgetsPlatformRuntime",
            AppRating::Optional,
            "Widgets Platform Runtime",
        ),
        app(
            "AD2F1837.OMENCommandCenter",
            AppRating::Optional,
            "HP OMEN Gaming Hub",
        ),
        app(
            "AcerIncorporated.AcerCareCenterS",
            AppRating::Optional,
            "Acer Care Center S",
        ),
        app("B9ECED6F.ASUSPCAssistant", AppRating::Optional, "MyASUS"),
        app("B9ECED6F.Glidex", AppRating::Optional, "ASUS GlideX"),
        app(
            "SAMSUNGELECTRONICSCoLtd.SamsungQuickShare",
            AppRating::Optional,
            "Samsung Quick Share",
        ),
        app(
            "9426MICRO-STARINTERNATION.MSICenter",
            AppRating::Optional,
            "MSI Center",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.PCGallery",
            AppRating::Optional,
            "Samsung Gallery",
        ),
        app(
            "SAMSUNGELECTRONICSCoLtd.SamsungFlux",
            AppRating::Optional,
            "Samsung Flow",
        ),
        app(
            "SAMSUNGELECTRONICSCoLtd.SamsungNotes",
            AppRating::Optional,
            "Samsung Notes",
        ),
        app(
            "B9ECED6F.ScreenPadMaster",
            AppRating::Optional,
            "ASUS ScreenXpert",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.SamsungStudio",
            AppRating::Optional,
            "Samsung Studio",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.SamsungScreenRecording",
            AppRating::Optional,
            "Samsung Screen Recorder",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.Bixby",
            AppRating::Optional,
            "Samsung Bixby",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.SamsungWelcome",
            AppRating::Optional,
            "Samsung Galaxy Book Experience",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.SmartThingsWindows",
            AppRating::Optional,
            "Samsung SmartThings",
        ),
        app(
            "SAMSUNGELECTRONICSCoLtd.MultiControl",
            AppRating::Optional,
            "Samsung Multi control",
        ),
        app(
            "SAMSUNGELECTRONICSCoLtd.SecondScreen",
            AppRating::Optional,
            "Samsung Second Screen",
        ),
        app(
            "SAMSUNGELECTRONICSCO.LTD.PENUP",
            AppRating::Optional,
            "Samsung PENUP",
        ),
        app(
            "9426MICRO-STARINTERNATION.BusinessCenter",
            AppRating::Optional,
            "MSI Center Pro",
        ),
        app(
            "AcerIncorporated.AcerRegistration",
            AppRating::Optional,
            "Acer Product Registration",
        ),
        app(
            "E0469640.SmartAppearance",
            AppRating::Optional,
            "Lenovo Smart Appearance",
        ),
        app(
            "LGElectronics.LGMonitorApp",
            AppRating::Optional,
            "LG Monitor App Installer",
        ),
        app(
            "AD2F1837.HPAIExperienceCenter",
            AppRating::Optional,
            "HP AI Experience Center",
        ),
        app(
            "AD2F1837.HPConnectedMusic",
            AppRating::Optional,
            "HP Connected Music",
        ),
        app(
            "AD2F1837.HPConnectedPhotopoweredbySnapfish",
            AppRating::Optional,
            "HP Connected Photo",
        ),
        app(
            "AD2F1837.HPDesktopSupportUtilities",
            AppRating::Optional,
            "HP Desktop Support Utilities",
        ),
        app("AD2F1837.HPEasyClean", AppRating::Optional, "HP Easy Clean"),
        app(
            "AD2F1837.HPFileViewer",
            AppRating::Optional,
            "HP File Viewer",
        ),
        app(
            "AD2F1837.HPJumpStarts",
            AppRating::Optional,
            "HP JumpStarts",
        ),
        app(
            "AD2F1837.HPPCHardwareDiagnosticsWindows",
            AppRating::Optional,
            "HP PC Hardware Diagnostics Windows",
        ),
        app(
            "AD2F1837.HPPowerManager",
            AppRating::Optional,
            "HP Power Manager",
        ),
        app("AD2F1837.HPPrinterControl", AppRating::Optional, "HP Smart"),
        app(
            "AD2F1837.HPPrivacySettings",
            AppRating::Optional,
            "HP PC Privacy Settings",
        ),
        app("AD2F1837.HPQuickDrop", AppRating::Optional, "HP QuickDrop"),
        app(
            "AD2F1837.HPQuickTouch",
            AppRating::Optional,
            "HP QuickTouch",
        ),
        app(
            "AD2F1837.HPRegistration",
            AppRating::Optional,
            "HP Registration",
        ),
        app(
            "AD2F1837.HPSupportAssistant",
            AppRating::Optional,
            "HP Support Assistant",
        ),
        app(
            "AD2F1837.HPSureShieldAI",
            AppRating::Optional,
            "HP Sure Shield AI",
        ),
        app(
            "AD2F1837.HPSystemInformation",
            AppRating::Optional,
            "HP System Information",
        ),
        app("AD2F1837.HPWelcome", AppRating::Optional, "HP Welcome"),
        app("AD2F1837.HPWorkWell", AppRating::Optional, "HP WorkWell"),
        app("AD2F1837.myHP", AppRating::Optional, "HP"),
        app(
            "E046963F.LenovoCompanion",
            AppRating::Optional,
            "Lenovo Vantage",
        ),
        app(
            "LenovoCompanyLimited.LenovoVantageService",
            AppRating::Optional,
            "Lenovo Vantage Service",
        ),
        app(
            "DellInc.DellSupportAssistforPCs",
            AppRating::Optional,
            "Dell SupportAssist",
        ),
        app(
            "DellInc.DellDigitalDelivery",
            AppRating::Optional,
            "Dell Digital Delivery",
        ),
        app(
            "DellInc.DellMobileConnect",
            AppRating::Optional,
            "Dell Mobile Connect",
        ),
    ];

    pub fn all() -> &'static [KnownApp] {
        Self::ALL
    }

    /// The app a package is, matched as Win11Debloat matches it; the longest id wins. `None` when not rated.
    pub fn find(package_name: &str) -> Option<&'static KnownApp> {
        static BY_LENGTH_DESC: OnceLock<Vec<&'static KnownApp>> = OnceLock::new();
        let ordered = BY_LENGTH_DESC.get_or_init(|| {
            let mut v: Vec<&'static KnownApp> = Self::ALL.iter().collect();
            // Stable sort preserves ALL order on ties, matching LINQ OrderByDescending.
            v.sort_by_key(|a| std::cmp::Reverse(a.app_id.len()));
            v
        });
        let needle_haystack_lower = package_name.to_ascii_lowercase();
        ordered
            .iter()
            .copied()
            .find(|a| needle_haystack_lower.contains(&a.app_id.to_ascii_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_exact_160_entries_and_longest_match_wins() {
        assert_eq!(KnownApps::ALL.len(), 160);
        let spotify = KnownApps::find("spotifyab.spotifymusic").unwrap();
        assert_eq!(spotify.name, "Spotify");
        assert_eq!(spotify.rating, AppRating::Safe);

        // Microsoft.MicrosoftPCManager is longer than Microsoft.PCManager.
        let pc_mgr = KnownApps::find("Microsoft.MicrosoftPCManager").unwrap();
        assert_eq!(pc_mgr.app_id, "Microsoft.MicrosoftPCManager");

        let store = KnownApps::find("Microsoft.WindowsStore").unwrap();
        assert_eq!(store.rating, AppRating::Unsafe);

        assert!(KnownApps::find("Contoso.UnknownApp").is_none());
    }
}
