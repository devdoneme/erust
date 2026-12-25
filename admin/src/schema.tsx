import { ProFormDigit, ProFormSelect, ProFormText } from '@ant-design/pro-components';

/** One attribute of a category's JSON Schema. Unknown keywords are kept. */
export interface Attribute {
    type?: string;
    title?: string;
    description?: string;
    enum?: (string | number)[];
    items?: { type?: string; enum?: (string | number)[] };
    minimum?: number;
    maximum?: number;
    /** Ours: chosen per variant (size, colour) unless told otherwise. */
    'x-variant'?: boolean;
    [keyword: string]: unknown;
}

export interface Schema {
    type?: string;
    properties?: Record<string, Attribute>;
    required?: string[];
    [keyword: string]: unknown;
}

export const label = (name: string, attribute?: Attribute) => attribute?.title || name;

const options = (values: (string | number)[]) => values.map((value) => ({ value, label: String(value) }));

/** The input for an attribute. `name` is its place in the form. */
export function SchemaField({ name, code, attribute, required, bare }: {
    name: (string | number)[]; code: string; attribute: Attribute; required: boolean; bare?: boolean;
}) {
    const text = label(code, attribute);
    const shared = {
        name,
        label: bare ? undefined : text,
        tooltip: bare ? undefined : attribute.description,
        rules: required ? [{ required: true, message: `Cần nhập ${text}` }] : undefined,
        formItemProps: bare ? { style: { marginBottom: 0 } } : undefined,
    };
    if (attribute.enum) return <ProFormSelect {...shared} options={options(attribute.enum)} />;
    switch (attribute.type) {
        case 'integer':
        case 'number':
            return (
                <ProFormDigit
                    {...shared}
                    min={attribute.minimum ?? Number.MIN_SAFE_INTEGER}
                    max={attribute.maximum}
                    fieldProps={{ precision: attribute.type === 'integer' ? 0 : undefined }}
                />
            );
        case 'boolean':
            return <ProFormSelect {...shared} options={[{ value: true as never, label: 'Có' }, { value: false as never, label: 'Không' }]} />;
        case 'array':
            return attribute.items?.enum
                ? <ProFormSelect {...shared} mode="multiple" options={options(attribute.items.enum)} />
                : <ProFormSelect {...shared} mode="tags" />;
        case 'object':
            // Rare, and has no field of its own; the value is left as it is.
            return null;
        default:
            return <ProFormText {...shared} />;
    }
}

/** Empty inputs are attributes the product does not have. */
export function filled(values: Record<string, unknown> | undefined): Record<string, unknown> {
    return Object.fromEntries(Object.entries(values ?? {}).filter(
        ([, v]) => v !== undefined && v !== null && v !== '' && !(Array.isArray(v) && v.length === 0),
    ));
}
