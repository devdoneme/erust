import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormDigit, ProFormRadio, ProFormDependency, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Tag } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, get, may, message as text, put } from '../api';
import { inVietnamese } from '../operations';

interface Rate { currency_from: string; currency_to: string; rate: number }
interface Rates { base_currency_code: string; rates: Rate[] }
type Way = 'from' | 'to';

/** Rates are kept with 12 decimals, which is 7 sure digits for a dong in dollars. */
const inverse = (rate: number) => Number((1 / rate).toPrecision(7));
const number = (n: number) => n.toLocaleString('vi-VN', { maximumSignificantDigits: 9 });

export default function CurrencyRates() {
    const { message } = App.useApp();
    const [all, setAll] = useState<Rates>();
    const [offered, setOffered] = useState<string[]>([]);
    const reload = async () => {
        try {
            const [rates, shop] = await Promise.all([get<Rates>('rest/directory/currency/rates'), get<{ available_currency_codes: string[] }>('rest/directory/currency')]);
            setAll(rates);
            setOffered(shop.available_currency_codes);
        } catch (e) {
            message.error(text(e));
        }
    };
    useEffect(() => { void reload(); }, []);
    const base = all?.base_currency_code ?? '';
    const save = async (currency_to: string, rate: number | null) => {
        try {
            await put('rest/directory/currency/rates', { rates: [{ currency_to, rate }] });
            await reload();
            return true;
        } catch (e) {
            message.error(inVietnamese(text(e)));
            return false;
        }
    };
    const form = (r?: Rate) => {
        // A dong is a small part of a dollar: the larger number is the one people know.
        const way: Way = r ? (r.rate < 1 ? 'to' : 'from') : base === 'VND' ? 'to' : 'from';
        return (
            <ModalForm<{ code: string; way: Way; amount: number }> key={`form-${base}`} title={r ? `Sửa tỷ giá ${r.currency_to}` : 'Thêm tỷ giá'} width={440} modalProps={{ destroyOnHidden: true }}
                initialValues={{ code: r?.currency_to, way, amount: r && (way === 'to' ? inverse(r.rate) : r.rate) }}
                trigger={r ? <a>Sửa</a> : <Button type="primary" disabled={!all}>Thêm tỷ giá</Button>}
                onFinish={(v) => save(v.code, v.way === 'to' ? 1 / v.amount : v.amount)}>
                <ProFormText name="code" label="Tiền tệ" placeholder="USD" disabled={!!r} normalize={(v?: string) => v?.toUpperCase()} rules={[{ required: true, pattern: /^[A-Z]{3}$/, message: 'Mã ba chữ cái, như USD' }]} />
                <ProFormDependency name={['code']}>
                    {({ code }: { code?: string }) => (
                        <ProFormRadio.Group name="way" label="Nhập theo" options={[{ value: 'to', label: `1 ${code || '…'} = ? ${base}` }, { value: 'from', label: `1 ${base} = ? ${code || '…'}` }]} />
                    )}
                </ProFormDependency>
                <ProFormDigit name="amount" label="Tỷ giá" min={0.0000001} fieldProps={{ controls: false }} rules={[{ required: true }]} />
            </ModalForm>
        );
    };
    return (
        <PageContainer title="Tỷ giá" subTitle={base && `Giá và đơn hàng lưu bằng ${base}; các tiền khác tính theo tỷ giá này`}
            extra={may(ACL.config) && <Link to="/stores/settings">Chọn tiền tệ cho khách trong Cấu hình</Link>}>
            <ProTable<Rate> rowKey="currency_to" search={false} options={false} pagination={false} loading={!all} dataSource={all?.rates.filter((r) => r.currency_from === base)} scroll={{ x: 'max-content' }}
                toolBarRender={() => [form()]}
                columns={[
                    { title: 'Tiền tệ', dataIndex: 'currency_to' },
                    { title: `1 đơn vị đổi ra ${base}`, align: 'right', render: (_, r) => number(inverse(r.rate)) },
                    { title: `1 ${base} đổi ra`, align: 'right', render: (_, r) => number(r.rate) },
                    { title: 'Khách chọn được', render: (_, r) => (offered.includes(r.currency_to) ? <Tag color="green">Có</Tag> : <Tag>Chưa bật</Tag>) },
                    {
                        title: '', render: (_, r) => (
                            <Space>
                                {form(r)}
                                <Popconfirm title={`Xóa tỷ giá ${r.currency_to}?`} description="Khách sẽ không chọn được tiền này nữa." onConfirm={() => save(r.currency_to, null)}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
