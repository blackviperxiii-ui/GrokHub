import { call } from "../../transport";

export interface LocationHit {
  city: string;
  region: string;
  country: string;
  countryCode: string;
  lat: number;
  lon: number;
  timezone: string;
}

export interface SavedLocation {
  id: string;
  label: string;
  city: string;
  region: string;
  country: string;
  countryCode: string;
  lat: number;
  lon: number;
  timezone: string;
}

export interface PersonalLocations {
  activeId: string | null;
  locations: SavedLocation[];
}

export function getPersonalLocations(): Promise<PersonalLocations> {
  return call<PersonalLocations>("get_personal_locations");
}

export function searchPersonalLocations(query: string): Promise<LocationHit[]> {
  return call<LocationHit[]>("search_personal_locations", { query });
}

export function addPersonalLocation(hit: LocationHit, label: string): Promise<PersonalLocations> {
  return call<PersonalLocations>("add_personal_location", { hit, label });
}

export function setActivePersonalLocation(id: string): Promise<PersonalLocations> {
  return call<PersonalLocations>("set_active_personal_location", { id });
}

export function removePersonalLocation(id: string): Promise<PersonalLocations> {
  return call<PersonalLocations>("remove_personal_location", { id });
}
