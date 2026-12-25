import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormDependency, ProFormDigit, ProFormSelect, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, put } from '../../api';
import { inVietnamese } from '../../operations';
import { exported } from './Exchange';

interface Rate { id: number; country: string; region: string; postcode: string; rate: number }
interface Country { id: string; full_name_english: string; available_regions: { code: string; name: string }[] | null }

export default function TaxRates() {
    const { message } = App.useApp();
    const [rates, setRates] = useState<Rate[]>();
    const [countries, setCountries] = useState<Country[]>([]);
    const reload = () => get<Rate[]>('v1/admin/system/tax-rates').then(setRates, (e) => message.error(text(e)));
    useEffect(() => {
        void reload();
        get<Country[]>('rest/directory/countries').then(setCountries, () => undefined);
    }, []);
    const about = (id: string) => countries.find((c) => c.id === id);
    const name = (id: string) => `${about(id)?.full_name_english ?? id} (${id})`;
    const region = (r: Rate) => (r.region === '*' ? 'Tất cả' : `${about(r.country)?.available_regions?.find((s) => s.code === r.region)?.name ?? ''} (${r.region})`);
    const place = (r: Rate) => [name(r.country), r.region !== '*' && region(r), r.postcode !== '*' && r.postcode].filter(Boolean).join(', ');
    const form = (rate?: Rate) => (
        <ModalForm<Rate> key="form" title={rate ? 'Sửa thuế suất' : 'Thêm thuế suất'} width={440} modalProps={{ destroyOnHidden: true }}
            initialValues={rate ? { ...rate, region: rate.region === '*' ? undefined : rate.region, postcode: rate.postcode === '*' ? '' : rate.postcode } : {}}
            trigger={rate ? <a>Sửa</a> : <Button type="primary">Thêm thuế suất</Button>}
            onFinish={async (v) => {
                try {
                    await put('v1/admin/system/tax-rates', { id: rate?.id, country: v.country, region: v.region ?? '*', postcode: v.postcode || '*', rate: v.rate });
                    await reload();
                    return true;
                } catch (e) {
                    message.error(inVietnamese(text(e)));
                    return false;
                }
            }}>
            <ProFormSelect name="country" label="Nước" showSearch allowClear={false} rules={[{ required: true }]} options={countries.map((c) => ({ value: c.id, label: name(c.id) }))} />
            <ProFormDependency name={['country']}>
                {({ country }: { country?: string }) => (country && about(country)?.available_regions
                    ? <ProFormSelect key={country} name="region" label="Bang / tỉnh" showSearch placeholder="Tất cả" options={about(country)?.available_regions?.map((s) => ({ value: s.code, label: `${s.name} (${s.code})` }))} /> : null)}
            </ProFormDependency>
            <ProFormText name="postcode" label="Mã bưu chính" placeholder="Tất cả" extra="Một mã: 90210. Các mã bắt đầu bằng: 902*. Một dải: 90001-90099." />
            <ProFormDigit name="rate" label="Thuế suất (%)" min={0} max={100} fieldProps={{ precision: 4 }} rules={[{ required: true }]} />
        </ModalForm>
    );
    return (
        <PageContainer title="Thuế suất" subTitle="Mỗi đơn chỉ dùng một mức: mức của nơi nhỏ nhất chứa địa chỉ giao hàng, bang trước rồi đến mã bưu chính">
            <ProTable<Rate> rowKey="id" search={false} options={false} pagination={{ defaultPageSize: 50, hideOnSinglePage: true }} loading={!rates} dataSource={rates} scroll={{ x: 'max-content' }}
                toolBarRender={() => [
                    ...(may(ACL.import) ? [<Link key="in" to="/system/data/import"><Button>Nhập từ CSV</Button></Link>] : []),
                    ...(may(ACL.export) ? [<Button key="out" href={exported('tax_rates')}>Xuất CSV</Button>] : []),
                    form(),
                ]}
                columns={[
                    { title: 'Nước', render: (_, r) => name(r.country) },
                    { title: 'Bang / tỉnh', render: (_, r) => region(r) },
                    { title: 'Mã bưu chính', render: (_, r) => (r.postcode === '*' ? 'Tất cả' : r.postcode) },
                    { title: 'Thuế suất', align: 'right', render: (_, r) => `${r.rate.toLocaleString('vi-VN', { maximumFractionDigits: 4 })}%` },
                    {
                        title: '', render: (_, r) => (
                            <Space>
                                {form(r)}
                                <Popconfirm title={`Xóa thuế suất ${place(r)}?`} onConfirm={() => del(`v1/admin/system/tax-rates/${r.id}`).then(reload, (e) => message.error(text(e)))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
