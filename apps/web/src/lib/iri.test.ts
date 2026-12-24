import { describe, expect, test } from 'bun:test';
import { isWeb, linkFor, shortIri } from './iri';

const base = 'https://kg.example.com/';

describe('shortIri', () => {
  test('uses the usual prefix of a vocabulary', () => {
    expect(shortIri('http://www.w3.org/2004/02/skos/core#prefLabel')).toBe('skos:prefLabel');
  });
  test('shortens an address of this server', () => {
    expect(shortIri(`${base}concept/sales/order%20date`, base)).toBe('…/concept/sales/order date');
  });
});

describe('linkFor', () => {
  test('opens the table that a column belongs to', () => {
    expect(linkFor(`${base}source/erp/erp/sales/orders/id`, base)).toEqual({ to: '/asset', search: { iri: `${base}source/erp/erp/sales/orders` } });
  });
  test('leaves addresses of others as they are', () => {
    expect(linkFor('http://www.wikidata.org/entity/Q64', base)).toMatchObject({ to: 'http://www.wikidata.org/entity/Q64', target: '_blank' });
    expect(isWeb('urn:isbn:1')).toBe(false);
  });
});
