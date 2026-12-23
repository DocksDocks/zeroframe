using Zeroframe.Core.Model;

namespace Zeroframe.Core.Catalog;

/// <summary>Win11Debloat's recommendation for removing an app.</summary>
public enum AppRating { Safe, Optional, Unsafe }

/// <param name="AppId">Win11Debloat's id, which it matches anywhere in a package name (Get-AppxPackage -Name "*id*").</param>
/// <param name="Name">Win11Debloat's English name for the app.</param>
public sealed record KnownApp(string AppId, AppRating Rating, string Name);

/// <summary>
/// The app packages Win11Debloat rates, from its Config/Apps.json (the Appx entries) and English names from
/// Config/Languages/en-US/Apps.json at commit 3ecb01efa057078ca022de7d370109eb1839f982 (2026-10-25). Its WinGet entries
/// (Store ids, not package names) are left out. Copied under Win11Debloat's licence:
///
/// MIT License
///
/// Copyright (c) 2020 Raphire (https://github.com/Raphire)
///
/// Permission is hereby granted, free of charge, to any person obtaining a copy
/// of this software and associated documentation files (the "Software"), to deal
/// in the Software without restriction, including without limitation the rights
/// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
/// copies of the Software, and to permit persons to whom the Software is
/// furnished to do so, subject to the following conditions:
///
/// The above copyright notice and this permission notice shall be included in all
/// copies or substantial portions of the Software.
///
/// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
/// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
/// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
/// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
/// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
/// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
/// SOFTWARE.
/// </summary>
public static class KnownApps
{
    public static readonly Source Source = new("Win11Debloat Apps.json",
        "https://github.com/Raphire/Win11Debloat/blob/3ecb01efa057078ca022de7d370109eb1839f982/Config/Apps.json");

    public static IReadOnlyList<KnownApp> All { get; } =
    [
        new("Clipchamp.Clipchamp", AppRating.Safe, "Microsoft Clipchamp"),
        new("Microsoft.3DBuilder", AppRating.Safe, "3D Builder"),
        new("Microsoft.549981C3F5F10", AppRating.Safe, "Cortana"),
        new("Microsoft.BingFinance", AppRating.Safe, "MSN Money"),
        new("Microsoft.BingFoodAndDrink", AppRating.Safe, "MSN Food & Drink"),
        new("Microsoft.BingHealthAndFitness", AppRating.Safe, "MSN Health & Fitness"),
        new("Microsoft.BingNews", AppRating.Safe, "Microsoft News"),
        new("Microsoft.BingSports", AppRating.Safe, "MSN Sports"),
        new("Microsoft.BingTranslator", AppRating.Safe, "Microsoft Translator"),
        new("Microsoft.BingTravel", AppRating.Safe, "MSN Travel"),
        new("Microsoft.BingWeather", AppRating.Safe, "MSN Weather"),
        new("Microsoft.Windows.AIHub", AppRating.Safe, "Copilot+ AI Hub"),
        new("Microsoft.PCManager", AppRating.Safe, "Microsoft PC Manager"),
        new("Microsoft.MicrosoftPCManager", AppRating.Safe, "Microsoft PC Manager"),
        new("Microsoft.Getstarted", AppRating.Safe, "Tips"),
        new("Microsoft.Messaging", AppRating.Safe, "Operator messages"),
        new("Microsoft.Microsoft3DViewer", AppRating.Safe, "3D Viewer"),
        new("Microsoft.MicrosoftJournal", AppRating.Safe, "Journal"),
        new("Microsoft.MicrosoftOfficeHub", AppRating.Safe, "Microsoft 365 Copilot"),
        new("Microsoft.MicrosoftPowerBIForWindows", AppRating.Safe, "Power BI"),
        new("Microsoft.MicrosoftSolitaireCollection", AppRating.Safe, "Microsoft Solitaire Collection"),
        new("Microsoft.MicrosoftStickyNotes", AppRating.Safe, "Sticky Notes"),
        new("Microsoft.MixedReality.Portal", AppRating.Safe, "Mixed Reality Portal"),
        new("Microsoft.NetworkSpeedTest", AppRating.Safe, "Network Speed Test"),
        new("Microsoft.Office.OneNote", AppRating.Safe, "OneNote for Windows 10 (Legacy)"),
        new("Microsoft.Office.Sway", AppRating.Safe, "Sway"),
        new("Microsoft.OneConnect", AppRating.Safe, "Mobile Plans"),
        new("Microsoft.Print3D", AppRating.Safe, "Print 3D"),
        new("Microsoft.PowerAutomateDesktop", AppRating.Safe, "Power Automate"),
        new("Microsoft.SkypeApp", AppRating.Safe, "Skype (UWP)"),
        new("Microsoft.Todos", AppRating.Safe, "Microsoft To Do"),
        new("Microsoft.Windows.DevHome", AppRating.Safe, "Windows Advanced Settings (Dev Home)"),
        new("Microsoft.WindowsAlarms", AppRating.Safe, "Clock"),
        new("Microsoft.WindowsFeedbackHub", AppRating.Safe, "Feedback Hub"),
        new("Microsoft.WindowsMaps", AppRating.Safe, "Windows Maps"),
        new("Microsoft.WindowsSoundRecorder", AppRating.Safe, "Sound Recorder"),
        new("Microsoft.XboxApp", AppRating.Safe, "Xbox Console Companion"),
        new("Microsoft.ZuneVideo", AppRating.Safe, "Movies & TV"),
        new("MicrosoftCorporationII.MicrosoftFamily", AppRating.Safe, "Microsoft Family Safety"),
        new("MicrosoftCorporationII.QuickAssist", AppRating.Safe, "Quick Assist"),
        new("MicrosoftTeams", AppRating.Safe, "Microsoft Teams (Old)"),
        new("MSTeams", AppRating.Safe, "Microsoft Teams (New)"),
        new("ACGMediaPlayer", AppRating.Safe, "ACG Player"),
        new("ActiproSoftwareLLC", AppRating.Safe, "Actipro apps (Code Writer)"),
        new("AdobeSystemsIncorporated.AdobePhotoshopExpress", AppRating.Safe, "Adobe Express Photos (formerly Photoshop Express)"),
        new("Amazon.com.Amazon", AppRating.Safe, "Amazon"),
        new("AmazonVideo.PrimeVideo", AppRating.Safe, "Prime Video for Windows"),
        new("Asphalt8Airborne", AppRating.Safe, "Asphalt 8: Airborne"),
        new("AutodeskSketchBook", AppRating.Safe, "Autodesk SketchBook"),
        new("CaesarsSlotsFreeCasino", AppRating.Safe, "Caesars Slots"),
        new("COOKINGFEVER", AppRating.Safe, "Cooking Fever"),
        new("CyberLinkMediaSuiteEssentials", AppRating.Safe, "CyberLink Media Suite"),
        new("DisneyMagicKingdoms", AppRating.Safe, "Disney Magic Kingdoms"),
        new("Disney.37853FC22B2CE", AppRating.Safe, "Disney+"),
        new("DrawboardPDF", AppRating.Safe, "Drawboard PDF"),
        new("Duolingo-LearnLanguagesforFree", AppRating.Safe, "Duolingo"),
        new("FACEBOOK.FACEBOOK", AppRating.Safe, "Facebook"),
        new("FarmVille2CountryEscape", AppRating.Safe, "FarmVille 2: Country Escape"),
        new("Flipboard", AppRating.Safe, "Flipboard"),
        new("HiddenCity", AppRating.Safe, "Hidden City: Hidden Object Adventure"),
        new("HULULLC.HULUPLUS", AppRating.Safe, "Hulu"),
        new("iHeartRadio", AppRating.Safe, "iHeartRadio"),
        new("Facebook.Instagram", AppRating.Safe, "Instagram"),
        new("king.com.BubbleWitch3Saga", AppRating.Safe, "Bubble Witch 3 Saga"),
        new("king.com.CandyCrushSaga", AppRating.Safe, "Candy Crush Saga"),
        new("king.com.CandyCrushSodaSaga", AppRating.Safe, "Candy Crush Soda Saga"),
        new("LinkedInforWindows", AppRating.Safe, "LinkedIn"),
        new("MarchofEmpires", AppRating.Safe, "March of Empires"),
        new("4DF9E0F8.Netflix", AppRating.Safe, "Netflix"),
        new("NYTCrossword", AppRating.Safe, "NYT Crossword"),
        new("OneCalendar", AppRating.Safe, "One Calendar"),
        new("PandoraMediaInc", AppRating.Safe, "Pandora"),
        new("PhototasticCollage", AppRating.Safe, "Phototastic Collage"),
        new("PicsArt-PhotoStudio", AppRating.Safe, "Picsart Photo Editor"),
        new("PolarrPhotoEditorAcademicEdition", AppRating.Safe, "Polarr Pro Photo Editor"),
        new("flaregamesGmbH.RoyalRevolt", AppRating.Safe, "Royal Revolt! / Royal Revolt 2"),
        new("Sidia.LiveWallpaper", AppRating.Safe, "Samsung Live Wallpaper"),
        new("SlingTV", AppRating.Safe, "Sling TV"),
        new("SpotifyAB.SpotifyMusic", AppRating.Safe, "Spotify"),
        new("BytedancePte.Ltd.TikTok", AppRating.Safe, "TikTok"),
        new("TuneInRadio", AppRating.Safe, "TuneIn Radio"),
        new("WinZipUniversal", AppRating.Safe, "WinZip Universal"),
        new("Microsoft.BingSearch", AppRating.Optional, "Microsoft Bing (Search)"),
        new("Microsoft.GamingApp", AppRating.Optional, "XBOX"),
        new("Microsoft.GetHelp", AppRating.Unsafe, "Get Help"),
        new("Microsoft.M365Companions", AppRating.Optional, "Microsoft 365 Companions"),
        new("Microsoft.MSPaint", AppRating.Optional, "Paint 3D"),
        new("Microsoft.OutlookForWindows", AppRating.Optional, "Outlook"),
        new("Microsoft.Paint", AppRating.Optional, "Paint"),
        new("Microsoft.People", AppRating.Safe, "Microsoft People"),
        new("MicrosoftCorporationII.Windows365", AppRating.Optional, "Windows App"),
        new("Microsoft.RemoteDesktop", AppRating.Optional, "Remote Desktop"),
        new("Microsoft.ScreenSketch", AppRating.Optional, "Snipping Tool"),
        new("Microsoft.StartExperiencesApp", AppRating.Optional, "Start Experiences App (Widgets)"),
        new("Microsoft.SurfaceHub", AppRating.Optional, "Surface"),
        new("Microsoft.Whiteboard", AppRating.Optional, "Microsoft Whiteboard"),
        new("Microsoft.Windows.Photos", AppRating.Optional, "Photos"),
        new("Microsoft.WindowsCalculator", AppRating.Optional, "Calculator"),
        new("Microsoft.WindowsCamera", AppRating.Optional, "Camera"),
        new("Microsoft.windowscommunicationsapps", AppRating.Safe, "Mail and Calendar"),
        new("Microsoft.WindowsNotepad", AppRating.Optional, "Notepad"),
        new("Microsoft.WindowsStore", AppRating.Unsafe, "Microsoft Store"),
        new("Microsoft.WindowsTerminal", AppRating.Unsafe, "Terminal"),
        new("Microsoft.Xbox.TCUI", AppRating.Unsafe, "Xbox Live (TCUI)"),
        new("Microsoft.XboxGameOverlay", AppRating.Optional, "Xbox Game Overlay"),
        new("Microsoft.XboxGamingOverlay", AppRating.Optional, "Game Bar"),
        new("Microsoft.XboxIdentityProvider", AppRating.Unsafe, "Xbox Identity Provider"),
        new("Microsoft.XboxSpeechToTextOverlay", AppRating.Unsafe, "Game Speech Window"),
        new("Microsoft.YourPhone", AppRating.Optional, "Phone Link"),
        new("Microsoft.ZuneMusic", AppRating.Optional, "Media Player"),
        new("MicrosoftWindows.CrossDevice", AppRating.Optional, "Mobile devices"),
        new("MicrosoftWindows.Client.WebExperience", AppRating.Optional, "Windows Web Experience Pack"),
        new("Microsoft.WidgetsPlatformRuntime", AppRating.Optional, "Widgets Platform Runtime"),
        new("AD2F1837.OMENCommandCenter", AppRating.Optional, "HP OMEN Gaming Hub"),
        new("AcerIncorporated.AcerCareCenterS", AppRating.Optional, "Acer Care Center S"),
        new("B9ECED6F.ASUSPCAssistant", AppRating.Optional, "MyASUS"),
        new("B9ECED6F.Glidex", AppRating.Optional, "ASUS GlideX"),
        new("SAMSUNGELECTRONICSCoLtd.SamsungQuickShare", AppRating.Optional, "Samsung Quick Share"),
        new("9426MICRO-STARINTERNATION.MSICenter", AppRating.Optional, "MSI Center"),
        new("SAMSUNGELECTRONICSCO.LTD.PCGallery", AppRating.Optional, "Samsung Gallery"),
        new("SAMSUNGELECTRONICSCoLtd.SamsungFlux", AppRating.Optional, "Samsung Flow"),
        new("SAMSUNGELECTRONICSCoLtd.SamsungNotes", AppRating.Optional, "Samsung Notes"),
        new("B9ECED6F.ScreenPadMaster", AppRating.Optional, "ASUS ScreenXpert"),
        new("SAMSUNGELECTRONICSCO.LTD.SamsungStudio", AppRating.Optional, "Samsung Studio"),
        new("SAMSUNGELECTRONICSCO.LTD.SamsungScreenRecording", AppRating.Optional, "Samsung Screen Recorder"),
        new("SAMSUNGELECTRONICSCO.LTD.Bixby", AppRating.Optional, "Samsung Bixby"),
        new("SAMSUNGELECTRONICSCO.LTD.SamsungWelcome", AppRating.Optional, "Samsung Galaxy Book Experience"),
        new("SAMSUNGELECTRONICSCO.LTD.SmartThingsWindows", AppRating.Optional, "Samsung SmartThings"),
        new("SAMSUNGELECTRONICSCoLtd.MultiControl", AppRating.Optional, "Samsung Multi control"),
        new("SAMSUNGELECTRONICSCoLtd.SecondScreen", AppRating.Optional, "Samsung Second Screen"),
        new("SAMSUNGELECTRONICSCO.LTD.PENUP", AppRating.Optional, "Samsung PENUP"),
        new("9426MICRO-STARINTERNATION.BusinessCenter", AppRating.Optional, "MSI Center Pro"),
        new("AcerIncorporated.AcerRegistration", AppRating.Optional, "Acer Product Registration"),
        new("E0469640.SmartAppearance", AppRating.Optional, "Lenovo Smart Appearance"),
        new("LGElectronics.LGMonitorApp", AppRating.Optional, "LG Monitor App Installer"),
        new("AD2F1837.HPAIExperienceCenter", AppRating.Optional, "HP AI Experience Center"),
        new("AD2F1837.HPConnectedMusic", AppRating.Optional, "HP Connected Music"),
        new("AD2F1837.HPConnectedPhotopoweredbySnapfish", AppRating.Optional, "HP Connected Photo"),
        new("AD2F1837.HPDesktopSupportUtilities", AppRating.Optional, "HP Desktop Support Utilities"),
        new("AD2F1837.HPEasyClean", AppRating.Optional, "HP Easy Clean"),
        new("AD2F1837.HPFileViewer", AppRating.Optional, "HP File Viewer"),
        new("AD2F1837.HPJumpStarts", AppRating.Optional, "HP JumpStarts"),
        new("AD2F1837.HPPCHardwareDiagnosticsWindows", AppRating.Optional, "HP PC Hardware Diagnostics Windows"),
        new("AD2F1837.HPPowerManager", AppRating.Optional, "HP Power Manager"),
        new("AD2F1837.HPPrinterControl", AppRating.Optional, "HP Smart"),
        new("AD2F1837.HPPrivacySettings", AppRating.Optional, "HP PC Privacy Settings"),
        new("AD2F1837.HPQuickDrop", AppRating.Optional, "HP QuickDrop"),
        new("AD2F1837.HPQuickTouch", AppRating.Optional, "HP QuickTouch"),
        new("AD2F1837.HPRegistration", AppRating.Optional, "HP Registration"),
        new("AD2F1837.HPSupportAssistant", AppRating.Optional, "HP Support Assistant"),
        new("AD2F1837.HPSureShieldAI", AppRating.Optional, "HP Sure Shield AI"),
        new("AD2F1837.HPSystemInformation", AppRating.Optional, "HP System Information"),
        new("AD2F1837.HPWelcome", AppRating.Optional, "HP Welcome"),
        new("AD2F1837.HPWorkWell", AppRating.Optional, "HP WorkWell"),
        new("AD2F1837.myHP", AppRating.Optional, "HP"),
        new("E046963F.LenovoCompanion", AppRating.Optional, "Lenovo Vantage"),
        new("LenovoCompanyLimited.LenovoVantageService", AppRating.Optional, "Lenovo Vantage Service"),
        new("DellInc.DellSupportAssistforPCs", AppRating.Optional, "Dell SupportAssist"),
        new("DellInc.DellDigitalDelivery", AppRating.Optional, "Dell Digital Delivery"),
        new("DellInc.DellMobileConnect", AppRating.Optional, "Dell Mobile Connect"),
    ];

    private static readonly KnownApp[] ByLengthDesc = [.. All.OrderByDescending(a => a.AppId.Length)];

    /// <summary>The app a package is, matched as Win11Debloat matches it; the longest id wins. Null when it isn't rated.</summary>
    public static KnownApp? Find(string packageName)
    {
        foreach (var app in ByLengthDesc)
        {
            if (packageName.Contains(app.AppId, StringComparison.OrdinalIgnoreCase))
                return app;
        }
        return null;
    }
}
