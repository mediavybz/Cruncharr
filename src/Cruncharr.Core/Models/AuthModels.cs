namespace Cruncharr.Core.Models;

public class CrToken
{
    public string? access_token { get; set; }
    public string? account_id { get; set; }
}

public class CrAuthSettings
{
    public string Endpoint { get; set; } = "tv/android_tv";
    public string UserAgent { get; set; } = "ANDROIDTV/3.75.0_22365 Android/16";
    public bool Video { get; set; } = true;
    public bool Audio { get; set; } = true;
}
