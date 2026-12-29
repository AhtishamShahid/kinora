/** Everything that makes the app Kinora, except the texts in messages/ and the icons in app/. */
export const APP_NAME = "Kinora";
export const APP_TITLE = `${APP_NAME} - AI presentation generator`;
/** The square sign, and the sign with the name. */
export const APP_MARK: string = new URL("../app/brand/mark.svg", import.meta.url).href;
export const APP_LOGO: string = new URL("../app/brand/logo.svg", import.meta.url).href;
/** Stands for the Presenton Cloud service in lists of providers. */
export const CLOUD_ICON: string = new URL("../app/brand/cloud.svg", import.meta.url).href;

/** Links in the page headers, shown once there is something to link to. */
export const REPOSITORY_URL: string | null = null;
export const COMMUNITY_CHAT_URL: string | null = null;
