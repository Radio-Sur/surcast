import { HttpResponse, http } from "msw";
import type {
  AdBreak,
  AdBreakSettings,
  AdPlay,
  Campaign,
  CampaignReport,
  CampaignSettings,
  Spot,
  SpotUploadResult,
  UpdateSpot,
} from "@/types/campaigns";

const CREATED_AT = "2026-01-01T00:00:00Z";

let nextId = 1;
let campaigns: Campaign[] = [];
let breaks: AdBreak[] = [];
let reports: CampaignReport[] = [];
let plays: AdPlay[] = [];

export function resetCampaignsState() {
  nextId = 1;
  campaigns = [];
  breaks = [];
  reports = [];
  plays = [];
}

export function fakeSpot(overrides?: Partial<Spot>): Spot {
  return {
    id: `spot-${nextId++}`,
    name: "Test Spot",
    enabled: true,
    weight: 1,
    duration_ms: 30_000,
    file_size: 500_000,
    mime_type: "audio/mpeg",
    loudness: -16,
    created_at: CREATED_AT,
    ...overrides,
  };
}

export function seedCampaign(overrides?: Partial<Campaign>): Campaign {
  const campaign: Campaign = {
    id: `campaign-${nextId++}`,
    station_id: "1",
    name: "Test Campaign",
    advertiser: "Test Advertiser",
    enabled: true,
    starts_on: "2026-01-01",
    ends_on: "2026-12-31",
    plays_per_day: 8,
    days: [],
    window_start: null,
    window_end: null,
    total_plays: null,
    state: "running",
    today: { planned: 8, aired: 0 },
    aired_total: 0,
    spots: [],
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
  };
  campaigns = [...campaigns, campaign];
  return campaign;
}

export function seedAdBreak(overrides?: Partial<AdBreak>): AdBreak {
  const adBreak: AdBreak = {
    id: `break-${nextId++}`,
    station_id: "1",
    name: "",
    enabled: true,
    times: [],
    every_minutes: 30,
    days: [],
    max_seconds: 120,
    opening_set_id: null,
    opening_template_id: null,
    closing_template_id: null,
    closing_set_id: null,
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
  };
  breaks = [...breaks, adBreak];
  return adBreak;
}

/** What the report and the list of plays answer, whatever the period and the campaign. */
export function seedReport(answer: { reports: CampaignReport[]; plays?: AdPlay[] }) {
  reports = answer.reports;
  plays = answer.plays ?? [];
}

const notFound = () => HttpResponse.json({ error: "NOT_FOUND", code: "NOT_FOUND" }, { status: 404 });
const noContent = () => new HttpResponse(null, { status: 204 });

function changeCampaign(id: unknown, change: (campaign: Campaign) => Campaign) {
  campaigns = campaigns.map((campaign) => (campaign.id === id ? change(campaign) : campaign));
  return campaigns.find((campaign) => campaign.id === id);
}

const STATION = "/api/stations/:stationId";

export const campaignsHandlers = [
  http.get(`${STATION}/campaigns`, ({ params }) =>
    HttpResponse.json(campaigns.filter((campaign) => campaign.station_id === params.stationId)),
  ),

  http.post(`${STATION}/campaigns`, async ({ params, request }) => {
    const body = (await request.json()) as CampaignSettings;
    return HttpResponse.json(seedCampaign({ ...body, station_id: params.stationId as string }), { status: 201 });
  }),

  http.get(`${STATION}/campaigns/plays`, () => HttpResponse.json(reports)),

  http.put(`${STATION}/campaigns/:campaignId`, async ({ params, request }) => {
    const body = (await request.json()) as CampaignSettings;
    const updated = changeCampaign(params.campaignId, (campaign) => ({
      ...campaign,
      ...body,
      state: body.enabled ? "running" : "paused",
    }));
    return updated ? HttpResponse.json(updated) : notFound();
  }),

  http.delete(`${STATION}/campaigns/:campaignId`, ({ params }) => {
    campaigns = campaigns.filter((campaign) => campaign.id !== params.campaignId);
    return noContent();
  }),

  http.get(`${STATION}/campaigns/:campaignId/plays`, ({ request }) => {
    const query = new URL(request.url).searchParams;
    const [page, perPage] = [Number(query.get("page")), Number(query.get("per_page"))];
    return HttpResponse.json({
      plays: plays.slice((page - 1) * perPage, page * perPage),
      total: plays.length,
      page,
      per_page: perPage,
    });
  }),

  http.get(`${STATION}/campaigns/:campaignId/plays/export`, () => HttpResponse.text("\ufeffday\r\n")),

  http.post(`${STATION}/campaigns/:campaignId/spots`, ({ params }) => {
    const result: SpotUploadResult = { spots: [fakeSpot({ name: "Uploaded Spot" })], errors: [] };
    const updated = changeCampaign(params.campaignId, (campaign) => ({
      ...campaign,
      spots: [...campaign.spots, ...result.spots],
    }));
    return updated ? HttpResponse.json(result, { status: 201 }) : notFound();
  }),

  http.put(`${STATION}/campaigns/:campaignId/spots/:spotId`, async ({ params, request }) => {
    const body = (await request.json()) as UpdateSpot;
    const updated = changeCampaign(params.campaignId, (campaign) => ({
      ...campaign,
      spots: campaign.spots.map((spot) => (spot.id === params.spotId ? { ...spot, ...body } : spot)),
    }));
    const spot = updated?.spots.find(({ id }) => id === params.spotId);
    return spot ? HttpResponse.json(spot) : notFound();
  }),

  http.delete(`${STATION}/campaigns/:campaignId/spots/:spotId`, ({ params }) => {
    changeCampaign(params.campaignId, (campaign) => ({
      ...campaign,
      spots: campaign.spots.filter(({ id }) => id !== params.spotId),
    }));
    return noContent();
  }),

  http.get(`${STATION}/ad-breaks`, ({ params }) =>
    HttpResponse.json(breaks.filter((adBreak) => adBreak.station_id === params.stationId)),
  ),

  http.post(`${STATION}/ad-breaks`, async ({ params, request }) => {
    const body = (await request.json()) as AdBreakSettings;
    return HttpResponse.json(seedAdBreak({ ...body, station_id: params.stationId as string }), { status: 201 });
  }),

  http.put(`${STATION}/ad-breaks/:breakId`, async ({ params, request }) => {
    const existing = breaks.find((adBreak) => adBreak.id === params.breakId);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as AdBreakSettings) };
    breaks = breaks.map((adBreak) => (adBreak.id === updated.id ? updated : adBreak));
    return HttpResponse.json(updated);
  }),

  http.delete(`${STATION}/ad-breaks/:breakId`, ({ params }) => {
    breaks = breaks.filter((adBreak) => adBreak.id !== params.breakId);
    return noContent();
  }),
];
